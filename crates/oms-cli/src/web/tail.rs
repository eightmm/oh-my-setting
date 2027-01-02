//! Which runs and conversations changed, for the pages that are open. One task looks for all
//! of them, and only while there is one. An event says what to read again and never what it is.
use super::{Server, hex, http::Refusal, random, talk::Seen};
use hyper::body::Bytes;
use oms_core::types::{Result, RunRecord, RunStatus};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    fs,
    os::unix::fs::MetadataExt,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicU64, Ordering::SeqCst},
    },
    task::{Context, Poll, ready},
    time::Duration,
};
use tokio::{
    sync::{Notify, OwnedSemaphorePermit, mpsc},
    time::{Instant, Interval, interval_at, sleep, sleep_until, timeout_at},
};

const EVERY: Duration = Duration::from_secs(1);
/// The records of live runs are read again this often: their owner may have died without
/// a word.
const SWEEP: Duration = Duration::from_secs(10);
/// Of those that have ended, only so many that changed last are looked at every time.
const PROMPT: usize = 2000;
/// A run directory without a record is of one that starts, for so long.
const STARTING: Duration = Duration::from_secs(60);
const BEAT: Duration = Duration::from_secs(15);
/// Events kept for a page that comes back.
const RING: usize = 512;
/// Events that a page may be behind before its stream is closed; it then comes back.
const BEHIND: usize = 128;
/// Live runs whose output is looked at, and conversations, together.
const WATCHED: usize = 8;
/// The Pi processes are given up for this round: the runs do not wait longer for them.
const TALK: Duration = Duration::from_secs(2);
/// Looks at the conversations in one round while a Pi writes in one; else there is one.
const LOOKS: u32 = 3;

/// What a page looks at more closely.
#[derive(Clone, PartialEq, Eq, Hash)]
pub enum Subject {
    Run(String),
    Session(String),
}

struct Event {
    number: u64,
    /// Only for those who watch this.
    only: Option<Subject>,
    text: Bytes,
}

struct Reader {
    to: mpsc::Sender<Bytes>,
    subject: Option<Subject>,
    /// It has heard of that once.
    met: bool,
    /// Its run has ended, and it was told.
    over: bool,
}

struct Hub {
    next: u64,
    ring: VecDeque<Event>,
    readers: Vec<Reader>,
}

pub struct Tail {
    /// Tells the numbers of this server from those of the one before.
    boot: String,
    hub: Mutex<Hub>,
    woken: Notify,
    generation: Arc<AtomicU64>,
}

/// What one page gets, for as long as its login holds.
pub struct Stream {
    first: VecDeque<Bytes>,
    more: mpsc::Receiver<Bytes>,
    beat: Interval,
    allowed: Box<dyn Fn() -> bool + Send>,
    _place: OwnedSemaphorePermit,
}

impl Stream {
    pub fn poll_next(&mut self, cx: &mut Context<'_>) -> Poll<Option<Bytes>> {
        if let Some(text) = self.first.pop_front() {
            return Poll::Ready(Some(text));
        }
        if let Poll::Ready(text) = self.more.poll_recv(cx) {
            return Poll::Ready(text);
        }
        ready!(self.beat.poll_tick(cx));
        // A write is what shows that nobody reads any more, and to a page that it still hears us.
        let beat = Bytes::from_static(b"event: beat\ndata: {}\n\n");
        Poll::Ready((self.allowed)().then_some(beat))
    }
}

impl Tail {
    pub fn new(generation: Arc<AtomicU64>) -> Result<Self> {
        Ok(Self {
            boot: hex(&random::<4>()?),
            hub: Mutex::new(Hub {
                next: 1,
                ring: VecDeque::new(),
                readers: Vec::new(),
            }),
            woken: Notify::new(),
            generation,
        })
    }

    fn hub(&self) -> MutexGuard<'_, Hub> {
        self.hub.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn event(&self, number: u64, name: &str, data: &Value) -> Bytes {
        format!(
            "id: {}.{number}\nevent: {name}\ndata: {data}\n\n",
            self.boot
        )
        .into()
    }

    /// Everything from now on, or from the event `last` on if it is still known.
    pub fn follow(
        &self,
        last: Option<&str>,
        subject: Option<Subject>,
        allowed: impl Fn() -> bool + Send + 'static,
        place: OwnedSemaphorePermit,
    ) -> std::result::Result<Stream, Refusal> {
        let mut hub = self.hub();
        hub.leave();
        if let Some(subject) = &subject {
            let mut watched = hub.watched();
            watched.insert(subject);
            if watched.len() > WATCHED {
                let text = format!("{WATCHED} runs and conversations are followed already");
                return Err(Refusal::busy(&text));
            }
        }
        let newest = hub.next - 1;
        let first = match last {
            // The number alone, to come back with.
            None => vec![format!("id: {}.{newest}\n\n", self.boot).into()],
            Some(last) => {
                let number = last
                    .strip_prefix(&self.boot)
                    .and_then(|n| n.strip_prefix('.'));
                let number = number.and_then(|n| n.parse().ok());
                let missed = number.and_then(|n: u64| hub.since(n, subject.as_ref()));
                missed.unwrap_or_else(|| vec![self.event(newest, "reset", &json!({}))])
            }
        };
        let (to, more) = mpsc::channel(BEHIND);
        hub.readers.push(Reader {
            to,
            subject,
            met: false,
            over: false,
        });
        self.woken.notify_one();
        Ok(Stream {
            first: first.into(),
            more,
            beat: interval_at(Instant::now() + BEAT, BEAT),
            allowed: Box::new(allowed),
            _place: place,
        })
    }

    /// Looks as long as there is a reader, and waits for one without a timer.
    pub async fn work(&self, server: Arc<Server>) {
        let mut index = Index::default();
        let mut seen = HashMap::new();
        let mut swept: Option<Instant> = None;
        loop {
            while self.idle() {
                self.woken.notified().await;
                swept = None;
            }
            let sweep = swept.is_none_or(|at| at.elapsed() >= SWEEP);
            if sweep {
                swept = Some(Instant::now());
            }
            let (runs, mut sessions) = self.hub().meet();
            let its = server.clone();
            let looked = tokio::task::spawn_blocking(move || {
                let mut index = index;
                let news = index.look(&its, sweep, &runs);
                (index, news)
            });
            let Ok((kept, news)) = looked.await else {
                // It broke off in a defect: begin anew rather than never again.
                index = Index::default();
                sleep(EVERY).await;
                continue;
            };
            index = kept;
            self.publish(news);
            // Last, so that no Pi holds up what the runs have to tell.
            let talks = async {
                let began = Instant::now();
                for n in 0..LOOKS {
                    // At fixed times, so that a Pi that says nothing makes the round no longer.
                    sleep_until(began + EVERY / LOOKS * n).await;
                    let news = timeout_at(began + TALK, heard(&server, &sessions, &mut seen));
                    let Ok(news) = news.await else { return };
                    self.send(news);
                    if !seen.values().any(|s| s.works) {
                        return;
                    }
                    // Who has just begun to watch has heard of it now.
                    sessions.values_mut().for_each(|new| *new = false);
                }
            };
            tokio::join!(talks, sleep(EVERY));
        }
    }

    fn idle(&self) -> bool {
        let mut hub = self.hub();
        hub.leave();
        hub.readers.is_empty()
    }

    fn publish(&self, news: Vec<News>) {
        if news.is_empty() {
            return;
        }
        // First: whoever hears of a change must not be shown the time before it.
        self.generation.fetch_add(1, SeqCst);
        self.send(news);
    }

    /// Has every page read again what it shows, though nothing else has changed.
    pub fn again(&self) {
        self.send(vec![News::Reset]);
    }

    /// The apps in the terminals are to be read again.
    pub fn apps(&self) {
        self.send(vec![News::Apps]);
    }

    /// The shared project board changed.
    pub fn board(&self) {
        self.send(vec![News::Board]);
    }

    fn send(&self, news: Vec<News>) {
        let mut hub = self.hub();
        for new in news {
            let number = hub.next;
            let (name, data) = new.parts();
            let text = self.event(number, name, &data);
            hub.next += 1;
            let ended = matches!(&new, News::Run { live: false, .. });
            let aside = matches!(&new, News::Output { .. } | News::Talk { .. });
            let of = new.of();
            hub.readers.retain_mut(|r| {
                let mine = of.is_some() && r.subject == of;
                r.over |= mine && ended;
                // One that is full is closed, and comes back with what it saw last.
                (aside && !mine) || r.to.try_send(text.clone()).is_ok()
            });
            if hub.ring.len() == RING {
                hub.ring.pop_front();
            }
            hub.ring.push_back(Event {
                number,
                only: of.filter(|_| aside),
                text,
            });
        }
    }
}

impl Hub {
    fn leave(&mut self) {
        self.readers.retain(|r| !r.to.is_closed());
    }

    fn watched(&self) -> HashSet<&Subject> {
        let open = self.readers.iter().filter(|r| !r.over);
        open.filter_map(|r| r.subject.as_ref()).collect()
    }

    /// The runs and the conversations to look at, and whether somebody has just begun to
    /// watch each.
    fn meet(&mut self) -> (HashMap<String, bool>, HashMap<String, bool>) {
        let (mut runs, mut sessions) = (HashMap::new(), HashMap::new());
        for reader in self.readers.iter_mut().filter(|r| !r.over) {
            let known = match &reader.subject {
                Some(Subject::Run(id)) => Some(runs.entry(id.clone())),
                Some(Subject::Session(id)) => Some(sessions.entry(id.clone())),
                None => None,
            };
            if let Some(known) = known {
                *known.or_default() |= !reader.met;
            }
            reader.met = true;
        }
        (runs, sessions)
    }

    /// What came after `number`; none if that is not known any more.
    fn since(&self, number: u64, subject: Option<&Subject>) -> Option<Vec<Bytes>> {
        let oldest = self.ring.front().map_or(self.next, |e| e.number);
        if number + 1 < oldest || number >= self.next {
            return None;
        }
        let later = self.ring.iter().filter(|e| e.number > number);
        let mine = later.filter(|e| e.only.is_none() || e.only.as_ref() == subject);
        Some(mine.map(|e| e.text.clone()).collect())
    }
}

enum News {
    Run {
        id: String,
        project: Option<String>,
        status: RunStatus,
        seq: u64,
        live: bool,
    },
    Output {
        id: String,
        end: u64,
    },
    Gone {
        id: String,
    },
    /// Pi has more to say in this conversation, or does not answer for it any more.
    Talk {
        id: String,
    },
    /// A Pi came or went.
    Sessions,
    /// An app in a terminal came, went or has another state or title.
    Apps,
    /// The shared project board changed.
    Board,
    /// What was read before may be old.
    Reset,
}

impl News {
    fn parts(&self) -> (&'static str, Value) {
        match self {
            Self::Run {
                id,
                project,
                status,
                seq,
                ..
            } => (
                "run",
                json!({"id": id, "project_id": project, "status": status, "seq": seq}),
            ),
            Self::Output { id, end } => ("output", json!({"id": id, "end": end})),
            Self::Gone { id } => ("gone", json!({"id": id})),
            Self::Talk { id } => ("talk", json!({"id": id})),
            Self::Sessions => ("sessions", json!({})),
            Self::Apps => ("apps", json!({})),
            Self::Board => ("board", json!({})),
            Self::Reset => ("reset", json!({})),
        }
    }

    /// What it is about.
    fn of(self) -> Option<Subject> {
        match self {
            Self::Run { id, .. } | Self::Output { id, .. } | Self::Gone { id } => {
                Some(Subject::Run(id))
            }
            Self::Talk { id } => Some(Subject::Session(id)),
            Self::Sessions | Self::Apps | Self::Board | Self::Reset => None,
        }
    }
}

/// The watched conversations of which there is another state than the one `seen` last. Who
/// has just begun to watch one hears of it in any case: it may have changed since the page.
async fn heard(
    server: &Server,
    watched: &HashMap<String, bool>,
    seen: &mut HashMap<String, Seen>,
) -> Vec<News> {
    seen.retain(|id, _| watched.get(id) == Some(&false));
    if watched.is_empty() {
        return Vec::new();
    }
    let Ok(all) = server.talk.seen(watched.keys()).await else {
        return Vec::new();
    };
    let mut news = Vec::new();
    for (id, now) in all {
        if seen.get(&id) != Some(&now) {
            news.push(News::Talk { id: id.clone() });
        }
        seen.insert(id, now);
    }
    news
}

/// Inode, time and size of a record, which every new version changes.
type Stamp = (u64, i64, i64, u64);

struct Known {
    stamp: Option<Stamp>,
    /// None while its record cannot be read.
    status: Option<RunStatus>,
    since: Instant,
}

impl Known {
    fn live(&self) -> bool {
        match self.status {
            Some(status) => status.is_live(),
            None => self.stamp.is_none() && self.since.elapsed() < STARTING,
        }
    }

    fn changed_at(&self) -> (i64, i64) {
        self.stamp
            .map_or((0, 0), |(_, secs, nanos, _)| (secs, nanos))
    }
}

/// The runs as they were last seen, also before nobody looked for a while.
#[derive(Default)]
struct Index {
    listed: Option<(i64, i64)>,
    /// When a socket of a Pi last came or went.
    sockets: Option<(i64, i64)>,
    /// Change signature of `<state>/board/*.json`.
    board: Option<(u64, i64, i64)>,
    runs: HashMap<String, Known>,
    /// Of the watched runs, how far their output went.
    ends: HashMap<String, u64>,
}

impl Index {
    fn look(&mut self, server: &Server, sweep: bool, watched: &HashMap<String, bool>) -> Vec<News> {
        let first = self.listed.is_none();
        let mut news = self.list(server, sweep);
        if first && self.listed.is_some() {
            // What it finds now may have changed since pages were made.
            news.push(News::Reset);
        }
        let sockets = server.talk.changed_at();
        if sockets != self.sockets && !first {
            news.push(News::Sessions);
        }
        self.sockets = sockets;
        let board = oms_core::board::changed_at(&server.manager.store);
        if board != self.board && !first {
            news.push(News::Board);
        }
        self.board = board;
        let mut changed = Vec::new();
        // One that has ended still changes: its patch is applied, or judged.
        let mut times: Vec<_> = self.runs.values().map(Known::changed_at).collect();
        let since = match times.len().checked_sub(PROMPT) {
            Some(older @ 1..) if !sweep => *times.select_nth_unstable(older).1,
            _ => (0, 0),
        };
        for (id, known) in &mut self.runs {
            if known.changed_at() < since && !known.live() {
                continue;
            }
            if let Some(run) = reread(server, id, known, sweep)
                && !first
            {
                changed.push(run);
            }
        }
        self.ends.retain(|id, _| watched.contains_key(id));
        for (id, new) in watched {
            let known = self.runs.get(id);
            let Ok((_, end)) = server.manager.store.transcript(id, Some(u64::MAX), 0) else {
                continue;
            };
            // Read after the record: of one that has ended, this is all there will be.
            let ended = known.is_some_and(|k| !k.live());
            let mut told = ended && changed.iter().any(|r| r.id == *id);
            // It may have ended before anyone looked.
            if ended
                && !told
                && let Ok(run) = server.manager.get(id)
            {
                changed.push(run);
                told = true;
            }
            if self.ends.insert(id.clone(), end) != Some(end) || *new || told {
                let id = id.clone();
                news.push(News::Output { id, end });
            }
        }
        let last = server.board.last();
        news.extend(changed.into_iter().map(|run| News::Run {
            project: last.as_ref().and_then(|n| n.of(&run)),
            status: run.status,
            seq: run.seq,
            live: run.status.is_live(),
            id: run.id,
        }));
        news
    }

    /// Reads the names again if one came or went.
    fn list(&mut self, server: &Server, sweep: bool) -> Vec<News> {
        let store = &server.manager.store;
        let dir = store.dir("");
        let Ok(meta) = fs::metadata(&dir) else {
            return Vec::new();
        };
        let at = (meta.mtime(), meta.mtime_nsec());
        if !sweep && self.listed == Some(at) {
            return Vec::new();
        }
        let Ok(names) = fs::read_dir(&dir) else {
            return Vec::new();
        };
        let names = names.filter_map(|e| e.ok()?.file_name().into_string().ok());
        let names: HashSet<String> = names.filter(|n| oms_core::store::plain_id(n)).collect();
        self.listed = Some(at);
        let mut news = Vec::new();
        self.runs.retain(|id, _| {
            let there = names.contains(id);
            if !there {
                news.push(News::Gone { id: id.clone() });
            }
            there
        });
        for id in names {
            self.runs.entry(id).or_insert_with(|| Known {
                stamp: None,
                status: None,
                since: Instant::now(),
            });
        }
        news
    }
}

/// The run if it is another than it was. Of a live one the owner may be gone without a
/// new record.
fn reread(server: &Server, id: &str, known: &mut Known, sweep: bool) -> Option<RunRecord> {
    let store = &server.manager.store;
    let meta = fs::metadata(store.dir(id).join("run.json")).ok()?;
    let stamp = Some((meta.ino(), meta.mtime(), meta.mtime_nsec(), meta.len()));
    let same = known.stamp == stamp;
    if same && !(sweep && known.live()) {
        return None;
    }
    known.stamp = stamp;
    let run = server.manager.get(id).ok();
    let before = std::mem::replace(&mut known.status, run.as_ref().map(|r| r.status));
    run.filter(|r| !same || before != Some(r.status))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::Semaphore;

    #[tokio::test]
    async fn who_does_not_read_is_dropped_and_old_events_are_forgotten() {
        let tail = Tail::new(Arc::default()).unwrap();
        let places = Arc::new(Semaphore::new(2));
        let follow = |last: Option<&str>| {
            let place = places.clone().try_acquire_owned().unwrap();
            tail.follow(last, None, || true, place).ok().unwrap()
        };
        let mut slow = follow(None);
        let news = |n: usize| News::Gone { id: n.to_string() };
        tail.publish((0..RING + 10).map(news).collect());
        assert!(tail.hub().readers.is_empty());
        let mut got = 0;
        while std::future::poll_fn(|cx| slow.poll_next(cx))
            .await
            .is_some()
        {
            got += 1;
        }
        // Its first piece has only a number.
        assert_eq!(got, BEHIND + 1);

        let first = |last: u64| {
            let mut stream = follow(Some(&format!("{}.{last}", tail.boot)));
            (stream.first.len(), stream.first.pop_front().unwrap())
        };
        assert_eq!(first(10).0, RING);
        let (n, text) = first(9);
        assert!(n == 1 && text.ends_with(b"event: reset\ndata: {}\n\n"));
    }
}

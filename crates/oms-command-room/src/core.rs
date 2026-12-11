use crate::model::*;
use crate::storage::{Snapshot, Store, same, stable};
use crate::value::{Value, array, encode, obj, strings};
use crate::{
    App, DeliveryRequest, Error, Result, Services, Session, checkpoint, digest, now, unique,
};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

const MAX_SELECTION_STREAM_BYTES: usize = 8 * MAX_SCAN_BYTES;

pub struct Room<'a> {
    pub(crate) repo: PathBuf,
    pub(crate) store: Option<Store>,
    pub(crate) session: Session,
    pub(crate) services: &'a dyn Services,
    pub(crate) stop: &'a AtomicBool,
    pub(crate) deadline: Option<std::time::Instant>,
    snapshots: crate::Shared<HashMap<String, Arc<Snapshot>>>,
    pub(crate) notices: crate::Shared<Vec<String>>,
}
#[derive(Clone, Debug)]
pub struct Join {
    pub participant: String,
    pub provider: String,
    pub role: String,
    pub model: Option<String>,
    pub label: Option<String>,
    pub native_session: Option<String>,
    pub owns: Vec<String>,
    pub parent: Option<String>,
    pub dispatch_role: Option<String>,
    pub purpose: Option<String>,
    pub state: Option<String>,
    pub alias: Option<String>,
    pub task_id: Option<String>,
}
impl Join {
    pub fn new(who: &str, provider: &str) -> Self {
        Self {
            participant: who.to_owned(),
            provider: provider.to_owned(),
            role: "main".to_owned(),
            model: None,
            label: None,
            native_session: None,
            owns: vec![],
            parent: None,
            dispatch_role: None,
            purpose: None,
            state: None,
            alias: None,
            task_id: None,
        }
    }
}
pub struct Send<'a> {
    pub sender: &'a str,
    pub recipient: &'a str,
    pub text: &'a str,
    pub kind: &'a str,
    pub reply_to: Option<&'a str>,
    pub message_id: Option<&'a str>,
    pub linked: bool,
    pub quiet: bool,
}
impl<'a> Send<'a> {
    pub fn note(sender: &'a str, recipient: &'a str, text: &'a str) -> Self {
        Self {
            sender,
            recipient,
            text,
            kind: "note",
            reply_to: None,
            message_id: None,
            linked: true,
            quiet: false,
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Selection {
    None,
    Ambiguous,
    Bound { room: String, participant: String },
}
#[derive(Clone, Debug)]
pub struct LineageEntry {
    pub id: String,
    pub calls: Vec<Value>,
    pub publications: Value,
    pub call_seqs: Value,
}
#[derive(Clone, Copy)]
pub(crate) enum Carry<'a> {
    No,
    DesktopOwner(&'a str),
    /// The native consumer an app intent captured for its receiver.
    Receiver(&'a str),
    Replay(Option<&'a str>),
}
impl Carry<'_> {
    pub fn active(self) -> bool {
        matches!(self, Self::Replay(_))
    }
}
impl<'a> Room<'a> {
    /// Applies one absolute budget to append locks and native producer proofs.
    pub fn with_deadline(mut self, deadline: std::time::Instant) -> Self {
        self.deadline = Some(deadline);
        self
    }
    fn checkpoint(&self) -> Result<()> {
        checkpoint(self.stop)?;
        if self
            .deadline
            .is_some_and(|at| std::time::Instant::now() >= at)
        {
            return Err(Error::new("room deadline expired"));
        }
        Ok(())
    }
    pub(crate) fn operations(&self) -> Result<Box<dyn crate::OperationsRead + '_>> {
        self.checkpoint()?;
        match self.deadline {
            Some(deadline) => self.services.operations_before(&self.repo, deadline),
            None => self.services.operations(&self.repo),
        }
    }

    pub fn open(
        repo: &Path,
        session: Session,
        services: &'a dyn Services,
        stop: &'a AtomicBool,
        create: bool,
        allow_foreign: bool,
    ) -> Result<Self> {
        checkpoint(stop)?;
        if create && session.child {
            return Err(Error::new("a worker cannot create a room"));
        }
        let repo = services.state_repository(repo)?;
        let repo = std::fs::canonicalize(repo).map_err(|_| Error::new("repository unavailable"))?;
        if !allow_foreign
            && session.room.is_some()
            && let Some(inherited) = &session.repository
        {
            let inherited = std::fs::canonicalize(services.state_repository(inherited)?)
                .map_err(|_| Error::new("inherited room repository unavailable"))?;
            if inherited != repo {
                return Err(Error::new(
                    "selected repository conflicts with the inherited room repository",
                ));
            }
        }
        let threads_exist = match std::fs::symlink_metadata(repo.join(".oms/threads")) {
            Ok(_) => true,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
            Err(_) => return Err(Error::new("room directory unavailable")),
        };
        let store = if create || threads_exist {
            Some(Store::open(&repo, create)?)
        } else {
            None
        };
        Ok(Self {
            repo,
            store,
            session,
            services,
            stop,
            deadline: None,
            snapshots: crate::Shared::new(HashMap::new()),
            notices: crate::Shared::new(Vec::new()),
        })
    }
    pub fn repository(&self) -> &Path {
        &self.repo
    }
    pub fn take_notices(&self) -> Vec<String> {
        std::mem::take(&mut *self.notices.borrow_mut())
    }
    pub(crate) fn storage(&self) -> Result<&Store> {
        self.store
            .as_ref()
            .ok_or_else(|| Error::new("room repository has no thread logs"))
    }
    pub(crate) fn snapshot(&self, id: &str) -> Result<Arc<Snapshot>> {
        identifier(id, "room")?;
        self.checkpoint()?;
        let store = self.storage()?;
        store.check()?;
        let cached = self.snapshots.borrow().get(id).cloned();
        if let Some(old) = cached {
            let mut reader = crate::storage::LogReader::open(&store.threads, Store::name(id))?;
            if let Some(snapshot) = reader.refresh(&old)? {
                let snapshot = Arc::new(snapshot);
                self.snapshots
                    .borrow_mut()
                    .insert(id.to_owned(), Arc::clone(&snapshot));
                return Ok(snapshot);
            }
            return Ok(old);
        }
        let snapshot = Arc::new(store.snapshot(id)?);
        self.snapshots
            .borrow_mut()
            .insert(id.to_owned(), Arc::clone(&snapshot));
        Ok(snapshot)
    }
    pub fn records(&self, id: &str) -> Result<Vec<Value>> {
        Ok(self.snapshot(id)?.rows.clone())
    }
    pub(crate) fn snapshot_for_write(&self, id: &str) -> Result<Arc<Snapshot>> {
        match self.snapshot(id) {
            Ok(snapshot) => Ok(snapshot),
            Err(_) => {
                let store = self.storage()?;
                let guard = match self.deadline {
                    Some(deadline) => store.lock_before(id, self.stop, deadline)?,
                    None => store.lock(id, self.stop)?,
                };
                store.recover_torn_tail(id, &guard)?;
                self.snapshot(id)
            }
        }
    }
    /// Return a request-scoped pinned snapshot when the log and its ancestry are
    /// still identity-, ownership-, permission-, and stat-identical, with zero
    /// additional file opens or byte reads.
    pub fn reusable_snapshot(&self, id: &str) -> Option<Arc<Snapshot>> {
        identifier(id, "room").ok()?;
        self.checkpoint().ok()?;
        let store = self.store.as_ref()?;
        let snapshot = self.snapshots.borrow().get(id).cloned()?;
        let size = usize::try_from(snapshot.stat.st_size).ok()?;
        if snapshot.id != id
            || snapshot.bytes.len() != size
            || snapshot.bytes.len() > crate::MAX_FILE
        {
            return None;
        }
        store.check().ok()?;
        let current = rustix::fs::statat(
            &store.threads.fd,
            Store::name(id),
            rustix::fs::AtFlags::SYMLINK_NOFOLLOW,
        )
        .ok()?;
        if !crate::storage::regular(&current) || !stable(&snapshot.stat, &current) {
            return None;
        }
        store.check().ok()?;
        Some(snapshot)
    }
    pub(crate) fn invalidate(&self, id: &str) {
        self.snapshots.borrow_mut().remove(id);
    }
    pub(crate) fn header(&self, id: &str) -> Result<Vec<Value>> {
        self.header_bounded(id, 2 * crate::MAX_ROW)
            .map(|(rows, _)| rows)
    }
    fn header_bounded(&self, id: &str, budget: usize) -> Result<(Vec<Value>, usize)> {
        identifier(id, "room")?;
        if budget == 0 {
            return Err(Error::new("room discovery byte limit"));
        }
        if let Some(snapshot) = self.snapshots.borrow().get(id) {
            let store = self.storage()?;
            store.check()?;
            let stat = rustix::fs::statat(
                &store.threads.fd,
                Store::name(id),
                rustix::fs::AtFlags::SYMLINK_NOFOLLOW,
            )
            .map_err(|_| Error::new("room log unavailable"))?;
            if stable(&snapshot.stat, &stat) {
                let used = snapshot
                    .ranges
                    .iter()
                    .take(2)
                    .next_back()
                    .map(|r| r.end)
                    .unwrap_or(0);
                if used > budget {
                    return Err(Error::new("room discovery byte limit"));
                }
                return Ok((snapshot.rows.iter().take(2).cloned().collect(), used));
            }
        }
        let store = self.storage()?;
        store.check()?;
        let (first, _, _) =
            store
                .threads
                .prefix_tail(&Store::name(id), budget.min(2 * crate::MAX_ROW), 0)?;
        store.check()?;
        let out = parse_header_lines(id, &first)?;
        Ok((out, first.len()))
    }
    pub(crate) fn predecessor(&self, id: &str) -> Result<Option<String>> {
        let rows = self.header(id)?;
        Ok(rows
            .get(1)
            .filter(|r| r["room_event"].text("kind") == "created")
            .and_then(|r| r["room_event"]["predecessor"].as_str())
            .map(str::to_owned))
    }
    pub(crate) fn tail_successor(&self, id: &str) -> Result<Option<String>> {
        identifier(id, "room")?;
        let store = self.storage()?;
        store.check()?;
        let (_, tail, stat) = store.threads.prefix_tail(&Store::name(id), 0, TAIL_BYTES)?;
        store.check()?;
        Ok(parse_tail_successor(id, &tail, stat.st_size as usize))
    }
    pub fn resolve(&self, id: &str) -> Result<String> {
        identifier(id, "room")?;
        let mut current = id.to_owned();
        let mut seen = BTreeSet::from([current.clone()]);
        for _ in 0..MAX_HOPS {
            self.checkpoint()?;
            let next = match self.tail_successor(&current) {
                Ok(Some(n)) => n,
                _ => return Ok(current),
            };
            if seen.contains(&next)
                || self.predecessor(&next).ok().flatten().as_deref() != Some(current.as_str())
            {
                return Ok(current);
            }
            seen.insert(next.clone());
            current = next;
        }
        Err(Error::new("room forwarding chain too long"))
    }
    pub fn same_room(&self, a: &str, b: &str) -> Result<bool> {
        Ok(a == b || !a.is_empty() && !b.is_empty() && self.resolve(a)? == self.resolve(b)?)
    }
    pub fn sealed_predecessors(&self, id: &str) -> Result<Vec<String>> {
        self.predecessors(id, true)
    }
    pub(crate) fn bound(&self, id: &str) -> Result<bool> {
        self.session
            .room
            .as_deref()
            .map(|r| self.same_room(r, id))
            .unwrap_or(Ok(false))
    }
    pub(crate) fn predecessors(&self, id: &str, sealed: bool) -> Result<Vec<String>> {
        let mut out = Vec::new();
        let mut current = id.to_owned();
        let mut seen = BTreeSet::from([current.clone()]);
        for _ in 0..MAX_HOPS {
            let Some(old) = self.predecessor(&current)? else {
                return Ok(out);
            };
            if seen.contains(&old) {
                if sealed {
                    return Err(Error::new("structured result lineage is not sealed"));
                }
                return Ok(out);
            }
            if sealed {
                match self.tail_successor(&old)? {
                    None => {
                        if project(&self.snapshot(&current)?.rows)?.flag("carried") {
                            return Err(Error::new("structured result lineage is unreadable"));
                        }
                        return Ok(out);
                    }
                    Some(next)
                        if next == current && crate::carry::successor_id(&old) == current => {}
                    _ => return Err(Error::new("structured result lineage is not sealed")),
                }
            }
            seen.insert(old.clone());
            out.push(old.clone());
            current = old;
        }
        if self.predecessor(&current)?.is_some() {
            Err(Error::new("structured result lineage is too long"))
        } else {
            Ok(out)
        }
    }
    pub(crate) fn structured_rows(&self, id: &str, rows: &[Value]) -> Result<Vec<Value>> {
        let mut out = Vec::new();
        for old in self.predecessors(id, true)?.iter().rev() {
            out.extend(structured_of(&self.snapshot(old)?.rows)?);
        }
        out.extend(structured_of(rows)?);
        Ok(out)
    }
    pub fn structured_events(&self, id: &str) -> Result<Vec<Value>> {
        let id = self.resolve(id)?;
        let snap = self.snapshot(&id)?;
        Ok(self
            .structured_rows(&id, &snap.rows)?
            .into_iter()
            .map(|r| r["room_event"].clone())
            .collect())
    }
    pub fn result_participant(&self, state: &Value, who: &str) -> Result<Value> {
        if state
            .list("participants")
            .iter()
            .any(|p| p.text("participant") == who)
        {
            return Ok(member(state, who)?.clone());
        }
        for old in self.predecessors(state.text("id"), true)? {
            let before = project(&self.snapshot(&old)?.rows)?;
            if before
                .list("participants")
                .iter()
                .any(|p| p.text("participant") == who)
            {
                return Ok(member(&before, who)?.clone());
            }
        }
        Ok(member(state, who)?.clone())
    }
    pub(crate) fn lineage_messages(
        &self,
        state: &Value,
        mids: &BTreeSet<String>,
    ) -> Result<BTreeMap<String, Value>> {
        let mut wanted = mids.clone();
        let mut out = BTreeMap::new();
        for old in self.predecessors(state.text("id"), true)? {
            if wanted.is_empty() {
                break;
            }
            for m in project(&self.snapshot(&old)?.rows)?.list("messages") {
                if wanted.remove(m.text("id")) {
                    out.insert(m.text("id").to_owned(), m.clone());
                }
            }
        }
        Ok(out)
    }
    pub(crate) fn append_at(
        &self,
        id: &str,
        event: &Value,
        text: &str,
        carry: Carry<'_>,
    ) -> Result<bool> {
        Ok(self.append_batch_at(id, &[(event, text, carry)])?[0])
    }
    pub(crate) fn append_batch_at(
        &self,
        id: &str,
        writes: &[(&Value, &str, Carry<'_>)],
    ) -> Result<Vec<bool>> {
        self.append_batch_at_enrolled(id, writes, None)
    }
    fn append_batch_at_enrolled(
        &self,
        id: &str,
        writes: &[(&Value, &str, Carry<'_>)],
        expected: Option<(&str, u64, &str)>,
    ) -> Result<Vec<bool>> {
        identifier(id, "room")?;
        if writes.is_empty() {
            return Ok(Vec::new());
        }
        self.checkpoint()?;
        let store = self.storage()?;
        let guard = match self.deadline {
            Some(deadline) => store.lock_before(id, self.stop, deadline)?,
            None => store.lock(id, self.stop)?,
        };
        guard.check().map_err(|e| Error::new(e.to_string()))?;
        let snapshot = match self.snapshot(id) {
            Ok(snapshot) => snapshot,
            Err(_) => {
                store.recover_torn_tail(id, &guard)?;
                self.snapshot(id)?
            }
        };
        let mut rows = snapshot.rows.clone();
        let mut ranges = snapshot.ranges.clone();
        let mut bytes = Vec::new();
        let mut applied = Vec::with_capacity(writes.len());
        let mut proofs = Vec::new();
        if let Some((participant, sequence, parent)) = expected {
            let state = project(&rows)?;
            let member = state
                .list("participants")
                .iter()
                .find(|p| p.text("participant") == participant)
                .ok_or_else(|| Error::new("checked leave participant unavailable"))?;
            if member.number("seq") != sequence
                || member.text("parent") != parent
                || member.text("role") != "advisor"
            {
                return Err(Error::new("checked leave enrollment changed"));
            }
            if !member.flag("joined") {
                return Ok(vec![false]);
            }
            let read = self.checked_leave_parent(&state, id, parent)?;
            read.check()?;
            proofs.push(read);
        }
        let mut seq = rows
            .iter()
            .filter_map(|r| r["seq"].as_i64())
            .max()
            .unwrap_or(0);
        for &(event, original, carry) in writes {
            self.checkpoint()?;
            if original.is_empty() {
                return Err(Error::new("--text or --text-file is required"));
            }
            check_turn_text(original)?;
            let text = turn_text(original);
            let text = text.as_str();
            if !self.validate_event_locked(
                &rows,
                event,
                text,
                carry,
                &mut proofs,
                text == original,
            )? {
                applied.push(false);
                continue;
            }
            let stamp = match carry {
                Carry::Replay(Some(t)) => {
                    if t.len() != 20
                        || t.bytes().enumerate().any(|(i, b)| match i {
                            4 | 7 => b != b'-',
                            10 => b != b'T',
                            13 | 16 => b != b':',
                            19 => b != b'Z',
                            _ => !b.is_ascii_digit(),
                        })
                        || chrono::NaiveDateTime::parse_from_str(t, "%Y-%m-%dT%H:%M:%SZ").is_err()
                        || t > now().as_str()
                    {
                        return Err(Error::new("invalid carried room time"));
                    }
                    t.to_owned()
                }
                _ => now(),
            };
            seq = seq
                .checked_add(1)
                .ok_or_else(|| Error::new("thread sequence exhausted"))?;
            let row = obj([
                ("schema", 1u64.into()),
                ("ts", stamp.into()),
                ("thread", id.into()),
                ("seq", seq.into()),
                ("role", "note".into()),
                ("agent", self.session.agent.clone().into()),
                ("text", text.into()),
                ("room_event", event.clone()),
            ]);
            let mut line = encode(&row, false, false)?;
            line.push(b'\n');
            if line.len() > crate::MAX_ROW
                || snapshot.bytes.len() + bytes.len() + line.len() > crate::MAX_FILE
            {
                return Err(Error::new("thread storage budget exceeded"));
            }
            let start = snapshot.bytes.len() + bytes.len();
            bytes.extend_from_slice(&line);
            ranges.push(start..snapshot.bytes.len() + bytes.len());
            rows.push(row);
            applied.push(true);
        }
        if bytes.is_empty() {
            return Ok(applied);
        }
        self.checkpoint()?;
        guard.check().map_err(|e| Error::new(e.to_string()))?;
        store.check()?;
        for proof in &proofs {
            proof.check()?;
        }
        self.checkpoint()?;
        let stat = store
            .threads
            .append(&Store::name(id), &snapshot.stat, &bytes)?;
        self.checkpoint().map_err(|e| {
            Error::new(format!(
                "Room append may already be published; reconcile: {}",
                e.message
            ))
        })?;
        for proof in &proofs {
            proof.check().map_err(|e| {
                Error::new(format!(
                    "room append proof changed; publication is uncertain: {e}"
                ))
            })?;
        }
        let mut full = snapshot.bytes.clone();
        full.extend_from_slice(&bytes);
        self.snapshots.borrow_mut().insert(
            id.to_owned(),
            Arc::new(Snapshot {
                id: id.to_owned(),
                bytes: full,
                rows,
                ranges,
                stat,
            }),
        );
        guard.release().map_err(|e| Error::new(e.to_string()))?;
        Ok(applied)
    }
    pub fn append(&self, id: &str, event: &Value, text: &str) -> Result<(bool, String)> {
        self.append_with(id, event, text, Carry::No)
    }
    fn append_with(
        &self,
        id: &str,
        event: &Value,
        text: &str,
        carry: Carry<'_>,
    ) -> Result<(bool, String)> {
        let target = self.resolve(id)?;
        match self.append_at(&target, event, text, carry) {
            Ok(v) => Ok((v, target)),
            Err(e)
                if e.message.contains("room continues as")
                    || e.message.contains("room carry is unfinished") =>
            {
                let target = self.settle(id)?;
                Ok((self.append_at(&target, event, text, carry)?, target))
            }
            Err(e) => Err(e),
        }
    }
    /// Record a call's sealed structured result and, in the same locked batch,
    /// its compact `result-<call>` handoff to the call's parent Main.
    ///
    /// Both identities derive from the sealed event, so replaying the same
    /// event appends nothing. The handoff is ordinary mail: delivery fencing
    /// (resumed attempt, rollover successor) and explicit ack decide which Main
    /// generation reads it. A call whose parent is no longer enrolled keeps
    /// only the structured result. Returns the Room the batch was written to.
    pub fn record_call_result(&self, id: &str, event: &Value) -> Result<String> {
        if self.session.child {
            return Err(Error::new(
                "result handoffs are written by the panel, not by a worker",
            ));
        }
        if event.text("kind") != "call-result" {
            return Err(Error::new("invalid structured call result"));
        }
        let mut target = self.settle(id)?;
        let mut rolled = false;
        loop {
            let state = project(&self.snapshot_for_write(&target)?.rows)?;
            let call = event.text("call_id");
            let notice = member(&state, call)
                .ok()
                .map(|p| p.text("parent"))
                .filter(|parent| !parent.is_empty() && member(&state, parent).is_ok())
                .map(|parent| {
                    obj([
                        ("kind", "message".into()),
                        ("id", format!("result-{call}").into()),
                        ("sender", call.into()),
                        ("recipient", parent.into()),
                        ("message_kind", "handoff".into()),
                    ])
                });
            let text = call_notice_text(event);
            let mut writes = vec![(event, "Call completed", Carry::No)];
            if let Some(notice) = &notice {
                writes.push((notice, text.as_str(), Carry::No));
            }
            match self.append_batch_at(&target, &writes) {
                Ok(_) => return Ok(target),
                Err(e)
                    if e.message.contains("room continues as")
                        || e.message.contains("room carry is unfinished") =>
                {
                    let next = self.settle(id)?;
                    if next == target {
                        return Err(e);
                    }
                    target = next;
                }
                Err(e) if e.message.contains("room message limit reached") && !rolled => {
                    rolled = true;
                    self.rollover(&target, None)?;
                    target = self.settle(id)?;
                }
                Err(e) => return Err(e),
            }
        }
    }
    pub fn create(
        &self,
        id: Option<&str>,
        title: &str,
        task: Option<&str>,
        creator: Option<&str>,
        predecessor: Option<&str>,
    ) -> Result<String> {
        if self.session.child {
            return Err(Error::new("a worker cannot create a room"));
        }
        let generated = format!("room-{}", &unique()?[..12]);
        let id = identifier(id.unwrap_or(&generated), "room")?;
        if title.trim().is_empty() || title.len() > 1000 {
            return Err(Error::new("room title needs 1..1000 bytes"));
        }
        let event = Self::created_event(task, creator, predecessor)?;
        check_turn_text(title)?;
        let stored_title = turn_text(title);
        let header = obj([
            ("schema", 1u64.into()),
            ("ts", now().into()),
            ("thread", id.into()),
            ("seq", 1u64.into()),
            ("role", "topic".into()),
            ("agent", self.session.agent.clone().into()),
            ("text", stored_title.clone().into()),
            ("live", true.into()),
        ]);
        self.validate_event_locked(
            std::slice::from_ref(&header),
            &event,
            title,
            Carry::No,
            &mut Vec::new(),
            false,
        )?;
        let row = obj([
            ("schema", 1u64.into()),
            ("ts", now().into()),
            ("thread", id.into()),
            ("seq", 2u64.into()),
            ("role", "note".into()),
            ("agent", self.session.agent.clone().into()),
            ("text", stored_title.into()),
            ("room_event", event),
        ]);
        let mut bytes = encode(&header, false, false)?;
        bytes.push(b'\n');
        bytes.extend(encode(&row, false, false)?);
        bytes.push(b'\n');
        let store = self.storage()?;
        let guard = match self.deadline {
            Some(deadline) => store.lock_before(id, self.stop, deadline)?,
            None => store.lock(id, self.stop)?,
        };
        guard.check().map_err(|e| Error::new(e.to_string()))?;
        store.check()?;
        if store.threads.exists(&Store::name(id))? {
            return Err(Error::new("room id already exists; join it explicitly"));
        }
        self.checkpoint()?;
        store.threads.create(&Store::name(id), &bytes)?;
        guard.release().map_err(|e| Error::new(e.to_string()))?;
        self.invalidate(id);
        self.write_current(id)?;
        Ok(id.to_owned())
    }
    pub(crate) fn created_event(
        task: Option<&str>,
        creator: Option<&str>,
        predecessor: Option<&str>,
    ) -> Result<Value> {
        let mut e = obj([("kind", "created".into())]);
        for (k, v) in [
            ("task_id", task),
            ("participant", creator),
            ("predecessor", predecessor),
        ] {
            if let Some(v) = v.filter(|v| !v.is_empty()) {
                identifier(v, k)?;
                e.set(k, v);
            }
        }
        Ok(e)
    }
    fn write_current(&self, id: &str) -> Result<()> {
        let root = oms_safe_fs::Root::open(&self.repo)
            .map_err(|e| Error::new(format!("room pointer root: {e:?}")))?;
        let task = root
            .read_no_follow(
                Path::new(".oms/task/current.md"),
                oms_safe_fs::ByteReadOptions {
                    missing_ok: true,
                    max_bytes: 1024 * 1024,
                },
            )
            .map_err(|_| Error::new("room task metadata unavailable"))?;
        let mut task_id = String::new();
        for line in String::from_utf8_lossy(&task).lines() {
            if line.starts_with("## ") {
                break;
            }
            if let Some(value) = line.strip_prefix("- task_id:") {
                task_id = value.trim_start().to_owned();
                break;
            }
        }
        let bytes = format!("{id} {} {task_id}\n", crate::unix_seconds()).into_bytes();
        let path = self.repo.join(".oms/threads/CURRENT");
        let lock = oms_lock::Lock::for_file(
            &path,
            oms_lock::Settings::from_env().map_err(|e| Error::new(e.to_string()))?,
        )
        .map_err(|e| Error::new(e.to_string()))?;
        let guard = Store::acquire(&lock, self.stop)?;
        self.checkpoint()?;
        root.atomic_mutate(
            Path::new(".oms/threads/CURRENT"),
            oms_safe_fs::MutationOptions {
                read: oms_safe_fs::ByteReadOptions {
                    missing_ok: true,
                    max_bytes: 65536,
                },
                max_output: 65536,
                ..Default::default()
            },
            |_| Ok::<_, Error>(bytes),
        )
        .map_err(|e| Error::new(format!("room current pointer publication: {e:?}")))?;
        guard.release().map_err(|e| Error::new(e.to_string()))
    }
    pub fn join(&self, id: &str, join: Join) -> Result<Value> {
        let provider = self.services.canonical_provider(&join.provider)?;
        let mut session = join.native_session;
        if session.as_deref() == Some("current") {
            if provider != "claude" {
                return Err(Error::new(
                    "current shortcut is for the calling Claude session",
                ));
            }
            session = Some(self.services.current_claude_session()?);
        }
        let label = join
            .label
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| join.participant.clone());
        let mut e = obj([
            ("kind", "join".into()),
            ("participant", join.participant.into()),
            ("provider", provider.into()),
            ("role", join.role.into()),
            ("model", join.model.into()),
            ("label", label.clone().into()),
            ("owns", join.owns.into()),
        ]);
        for (k, v) in [
            ("parent", join.parent),
            ("dispatch_role", join.dispatch_role),
            ("purpose", join.purpose),
            ("state", join.state),
            ("alias", join.alias),
            ("task_id", join.task_id),
        ] {
            if let Some(v) = v {
                e.set(k, v);
            }
        }
        if let Some(s) = session.filter(|s| !s.is_empty()) {
            e.set("consumer", &digest(s.as_bytes())[..32]);
        }
        self.append(id, &e, &format!("Joined: {label}"))?;
        Ok(e)
    }
    /// Bind a Main's native session. With `attempt`, an explicit panel Main
    /// resume rebinds the same participant to that working attempt, keeping
    /// its enrollment, ownership and acknowledgments; its delivery lock is held
    /// across the append so no delivery interleaves.
    pub fn bind(&self, id: &str, who: &str, native: &str, attempt: Option<&str>) -> Result<Value> {
        self.snapshot_for_write(&self.resolve(id)?)?;
        let native = if native == "current" {
            if member(&self.status(id, false)?, who)?.text("provider") != "claude" {
                return Err(Error::new(
                    "current shortcut is for the calling Claude session",
                ));
            }
            self.services.current_claude_session()?
        } else {
            native.to_owned()
        };
        identifier(&native, "native session")?;
        let mut e = obj([
            ("kind", "bind".into()),
            ("participant", who.into()),
            ("consumer", digest(native.as_bytes())[..32].into()),
        ]);
        let Some(attempt) = attempt else {
            self.append(id, &e, "Native session bound")?;
            return Ok(e);
        };
        identifier(attempt, "resumed attempt")?;
        let wait = self
            .deadline
            .map_or(std::time::Duration::from_secs(10), |d| {
                d.saturating_duration_since(std::time::Instant::now())
            });
        let _delivery = self.delivery_lock(who, wait)?;
        let state = self.status(id, false)?;
        let p = member(&state, who)?;
        let replaces = match p.text("attempt") {
            "" => self.previous_attempt(&state, p, attempt)?,
            known => known.to_owned(),
        };
        e.set("previous", p["consumer"].clone());
        e.set("attempt", attempt);
        e.set("replaces", replaces);
        // A refused resume may still settle an interrupted rollover (publishing `carried`).
        self.append(id, &e, "Main resumed")?;
        Ok(e)
    }
    /// Hold `who`'s delivery lock, waiting at most `wait`. Delivery takes it
    /// from its snapshot through cursor publication, before any writer lock.
    pub fn delivery_lock(
        &self,
        who: &str,
        wait: std::time::Duration,
    ) -> Result<impl Drop + use<'_>> {
        identifier(who, "participant")?;
        self.storage()?.delivery_lock(who, self.stop, wait)
    }
    /// The newest attempt before `attempt` that owned `p`; validation proves it.
    fn previous_attempt(&self, state: &Value, p: &Value, attempt: &str) -> Result<String> {
        let read = self.operations()?;
        let attempts = read.attempts();
        let end = attempts
            .iter()
            .position(|a| a.attempt_id == attempt)
            .unwrap_or(attempts.len());
        attempts[..end]
            .iter()
            .rev()
            .find(|a| {
                a.tool == "panel-main"
                    && a.refs
                        .get("panel_room_participant")
                        .and_then(Value::as_str)
                        .unwrap_or(&a.attempt_id)
                        == p.text("participant")
                    && self
                        .same_room(a.refs.text("panel_room_id"), state.text("id"))
                        .unwrap_or(false)
            })
            .map(|a| a.attempt_id.clone())
            .ok_or_else(|| {
                Error::new("native resume main ownership or terminal release is unverified")
            })
    }
    pub fn scope(&self, id: &str, who: &str, scopes: &[String]) -> Result<Value> {
        let e = obj([
            ("kind", "scope".into()),
            ("participant", who.into()),
            ("owns", scopes.to_vec().into()),
        ]);
        self.append(
            id,
            &e,
            &format!(
                "Scope: {}",
                if scopes.is_empty() {
                    "cleared".to_owned()
                } else {
                    scopes.join(", ")
                }
            ),
        )?;
        Ok(e)
    }
    pub fn describe(&self, id: &str, who: &str, label: &str) -> Result<Value> {
        let e = obj([
            ("kind", "describe".into()),
            ("participant", who.into()),
            ("label", label.into()),
        ]);
        self.append(id, &e, "Work description updated")?;
        Ok(e)
    }
    /// Exact enrollment CAS under the Room writer. This supplies no cleanup
    /// authority: the native caller must retain its actual sealed owner proof.
    /// The current parent Operations guard remains pinned through publication.
    pub fn leave_if_enrolled(
        &self,
        id: &str,
        who: &str,
        sequence: u64,
        parent: &str,
    ) -> Result<Value> {
        if self.resolve(id)? != id {
            return Err(Error::new(
                "checked leave room generation changed; reconcile",
            ));
        }
        let event = obj([("kind", "leave".into()), ("participant", who.into())]);
        self.append_batch_at_enrolled(
            id,
            &[(&event, "Owned participant cleanup confirmed", Carry::No)],
            Some((who, sequence, parent)),
        )?;
        Ok(obj([("status", "left".into())]))
    }
    pub fn leave(&self, id: &str, who: &str) -> Result<Value> {
        self.append(
            id,
            &obj([("kind", "leave".into()), ("participant", who.into())]),
            "Participant left",
        )?;
        Ok(obj([("status", "left".into())]))
    }
    pub fn close(&self, id: &str, who: &str) -> Result<Value> {
        if self.session.child {
            return Err(Error::new(
                "a worker can only message or acknowledge as its admitted room participant",
            ));
        }
        for _ in 0..MAX_HOPS {
            let target = self.settle(id)?;
            let guard = self.storage()?.rollover_lock(&target, self.stop)?;
            if self.resolve(id)? == target {
                guard.check()?;
                self.append(
                    id,
                    &obj([("kind", "closed".into()), ("participant", who.into())]),
                    "Room closed",
                )?;
                return Ok(obj([("status", "closed".into())]));
            }
        }
        Err(Error::new("room forwarding chain too long"))
    }
    pub fn swap_main(
        &self,
        id: &str,
        who: &str,
        provider: &str,
        model: &str,
        attempt: &str,
        harness: &str,
    ) -> Result<Value> {
        let mut e = obj([
            ("kind", "main-swap".into()),
            ("participant", who.into()),
            ("provider", provider.into()),
            ("model", model.into()),
            ("attempt", attempt.into()),
            ("harness", harness.into()),
        ]);
        // The panel's process proof is for this exact Room generation. The
        // locked validator refuses a superseded Room before publishing.
        self.append_at(id, &e, &format!("Main swapped to {model}"), Carry::No)?;
        e.set("room", id);
        Ok(e)
    }
    pub fn send(&self, id: &str, send: Send<'_>) -> Result<Value> {
        if send.text.trim().is_empty() || send.text.len() > 4000 {
            return Err(Error::new("message needs 1..4000 UTF-8 bytes"));
        }
        let mut reply = send.reply_to.map(str::to_owned);
        let target = self.resolve(id)?;
        if send.kind == "answer" && reply.is_none() && send.linked {
            let pending = open_questions(
                &project(&self.snapshot_for_write(&target)?.rows)?,
                Some(send.sender),
                None,
            )
            .into_iter()
            .filter(|q| q.text("sender") == send.recipient)
            .collect::<Vec<_>>();
            if pending.len() > 1 {
                return Err(Error::new(format!(
                    "{} has {} open questions to you; choose one with --reply-to: {}",
                    send.recipient,
                    pending.len(),
                    pending
                        .iter()
                        .take(8)
                        .map(|q| q.text("id"))
                        .collect::<Vec<_>>()
                        .join(", ")
                )));
            }
            if let Some(q) = pending.first() {
                reply = Some(q.text("id").to_owned());
                self.notices.borrow_mut().push(format!(
                    "room: linked this answer to open question {}",
                    q.text("id")
                ));
            }
        }
        if let Some(mid) = &reply {
            let state = project(&self.snapshot_for_write(&target)?.rows)?;
            if !state["predecessor"].is_null()
                && !state.list("messages").iter().any(|m| m.text("id") == mid)
            {
                let found = self.lineage_messages(&state, &BTreeSet::from([mid.clone()]))?;
                if let Some(original) = found.get(mid)
                    && original
                        .list("targets")
                        .iter()
                        .any(|p| p.as_str() == Some(send.sender))
                    && send.recipient == original.text("sender")
                {
                    self.notices.borrow_mut().push(format!("room: {mid} stayed in a sealed predecessor when it rolled over; sending without --reply-to"));
                    reply = None;
                }
            }
        }
        let mut e = obj([
            ("kind", "message".into()),
            (
                "id",
                send.message_id
                    .map(str::to_owned)
                    .unwrap_or(format!("msg-{}", unique()?))
                    .into(),
            ),
            ("sender", send.sender.into()),
            ("recipient", send.recipient.into()),
            ("message_kind", send.kind.into()),
        ]);
        if let Some(v) = reply {
            e.set("reply_to", v);
        }
        if send.quiet {
            e.set("quiet", true);
        }
        match self.append(id, &e, send.text) {
            Ok(_) => (),
            Err(e2) if e2.message.contains("room message limit reached") && !self.session.child => {
                self.rollover(&self.resolve(id)?, None)?;
                self.append(id, &e, send.text)?;
            }
            Err(e) => return Err(e),
        }
        Ok(e)
    }
    pub fn acknowledge(&self, id: &str, who: &str, mids: &[String]) -> Result<()> {
        if mids.is_empty() || mids.len() > 200 {
            return Err(Error::new("ack requires bounded message ids"));
        }
        for mid in mids {
            identifier(mid, "message")?;
        }
        let id = self.resolve(id)?;
        let state = project(&self.snapshot_for_write(&id)?.rows)?;
        let known: BTreeSet<_> = state
            .list("messages")
            .iter()
            .map(|m| m.text("id").to_owned())
            .collect();
        let wanted = mids
            .iter()
            .filter(|mid| !known.contains(*mid))
            .cloned()
            .collect();
        let prior = self.lineage_messages(&state, &wanted)?;
        let selected: Vec<String> = mids
            .iter()
            .filter(|mid| {
                prior.get(*mid).is_none_or(|m| {
                    !m.list("received_by")
                        .iter()
                        .any(|p| p.as_str() == Some(who))
                })
            })
            .cloned()
            .collect();
        if selected.is_empty() {
            return Ok(());
        }
        self.append(
            &id,
            &obj([
                ("kind", "received".into()),
                ("participant", who.into()),
                ("messages", selected.into()),
            ]),
            "Messages consumed",
        )?;
        Ok(())
    }
    pub fn messages(&self, id: &str) -> Result<Vec<Value>> {
        Ok(project(&self.snapshot(&self.resolve(id)?)?.rows)?
            .list("messages")
            .to_vec())
    }
    pub fn status(&self, id: &str, exact: bool) -> Result<Value> {
        let id = if exact {
            id.to_owned()
        } else {
            self.resolve(id)?
        };
        let snapshot = self.snapshot(&id)?;
        self.status_rows(&id, &snapshot.rows)
    }
    pub(crate) fn status_rows(&self, id: &str, rows: &[Value]) -> Result<Value> {
        let mut state = project(rows)?;
        if !state["successor"].is_null() {
            self.later_receipts(&mut state)?;
        }
        let messages = state.list("messages").to_vec();
        let live: BTreeSet<_> = state
            .list("participants")
            .iter()
            .filter(|p| p.flag("joined"))
            .map(|p| p.text("participant").to_owned())
            .collect();
        state.set("message_count", messages.len());
        state.set(
            "pending_count",
            messages
                .iter()
                .map(|m| {
                    m.list("pending_for")
                        .iter()
                        .filter(|p| live.contains(p.as_str().unwrap_or("")))
                        .count()
                })
                .sum::<usize>(),
        );
        let mut statuses = obj([]);
        let mut results = obj([]);
        let parents: BTreeMap<_, _> = state
            .list("participants")
            .iter()
            .filter(|p| p.text("role") != "main")
            .map(|p| {
                (
                    p.text("participant").to_owned(),
                    p.text("parent").to_owned(),
                )
            })
            .collect();
        for m in &messages {
            if m.text("message_kind") == "status" {
                statuses.set(
                    m.text("sender"),
                    obj([
                        ("text", m["text"].clone()),
                        ("ts", m["ts"].clone()),
                        ("seq", m["seq"].clone()),
                    ]),
                );
            }
            if let Some(call) = m.text("id").strip_prefix("result-")
                && m.text("sender") == call
                && m.text("message_kind") == "handoff"
                && parents.get(call).is_some_and(|p| p == m.text("recipient"))
            {
                let code = m.text("text").strip_prefix("Call exit=").and_then(|rest| {
                    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
                    if digits.is_empty()
                        || digits.len() > 4
                        || rest[digits.len()..]
                            .chars()
                            .next()
                            .is_some_and(|c| c.is_alphanumeric() || c == '_')
                    {
                        None
                    } else {
                        digits.parse::<i64>().ok()
                    }
                });
                results.set(
                    call,
                    obj([
                        ("exit", code.map(Value::from).unwrap_or(Value::Null)),
                        ("ts", m["ts"].clone()),
                        ("seq", m["seq"].clone()),
                        ("read", m.list("pending_for").is_empty().into()),
                    ]),
                );
            }
        }
        for row in self.structured_rows(id, rows)? {
            let e = &row["room_event"];
            if e.text("kind") == "call-result" {
                let old = &results[e.text("call_id")];
                let mut result = e.clone();
                result.set(
                    "ts",
                    old.get("ts").cloned().unwrap_or_else(|| row["ts"].clone()),
                );
                result.set(
                    "seq",
                    old.get("seq")
                        .cloned()
                        .unwrap_or_else(|| row["seq"].clone()),
                );
                result.set("read", old.get("read").cloned().unwrap_or(true.into()));
                results.set(e.text("call_id"), result);
            }
        }
        let mut questions = open_questions(&state, None, None);
        questions.truncate(32);
        for q in &mut questions {
            q.remove("age");
        }
        state.set("statuses", statuses);
        state.set("open_questions", questions);
        state.set("call_results", results);
        state.set(
            "received_count",
            messages
                .iter()
                .map(|m| m.list("received_by").len())
                .sum::<usize>(),
        );
        state.set(
            "answered_count",
            messages.iter().filter(|m| m.flag("answered")).count(),
        );
        let mut pairs: Vec<Value> = Vec::new();
        for m in &messages {
            for target in m.list("targets") {
                let target = target
                    .as_str()
                    .ok_or_else(|| Error::new("invalid target"))?;
                let at = pairs
                    .iter()
                    .position(|p| {
                        p.text("sender") == m.text("sender") && p.text("recipient") == target
                    })
                    .unwrap_or_else(|| {
                        pairs.push(obj([
                            ("sender", m["sender"].clone()),
                            ("recipient", target.into()),
                            ("sent", 0u64.into()),
                            ("pending", 0u64.into()),
                        ]));
                        pairs.len() - 1
                    });
                let p = &mut pairs[at];
                p.set("sent", p.number("sent") + 1);
                if m.list("pending_for")
                    .iter()
                    .any(|v| v.as_str() == Some(target))
                {
                    p.set("pending", p.number("pending") + 1);
                }
            }
        }
        state.set("pairs", pairs);
        let mut pending = Vec::new();
        for m in &messages {
            if !m.list("pending_for").is_empty() {
                let mut p = obj([]);
                for k in [
                    "id",
                    "pending_for",
                    "sender",
                    "recipient",
                    "message_kind",
                    "answered",
                    "ts",
                ] {
                    p.set(k, m[k].clone());
                }
                p.set("text", truncate_text(&m["text"], 300));
                pending.push(p);
            }
        }
        let truncated = pending.len() > 500;
        let skip = pending.len().saturating_sub(500);
        state.set(
            "pending_messages",
            pending.into_iter().skip(skip).collect::<Vec<_>>(),
        );
        state.set("pending_messages_truncated", truncated);
        state.set(
            "messages",
            messages
                .into_iter()
                .rev()
                .take(12)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect::<Vec<_>>(),
        );
        Ok(state)
    }
    fn later_receipts(&self, state: &mut Value) -> Result<()> {
        let mut current = state.text("id").to_owned();
        let mut seen = BTreeSet::from([current.clone()]);
        let mut next = state["successor"].as_str().map(str::to_owned);
        let mut messages = state.list("messages").to_vec();
        for _ in 0..MAX_HOPS {
            let Some(n) = next else {
                break;
            };
            if seen.contains(&n) || self.predecessor(&n)?.as_deref() != Some(current.as_str()) {
                break;
            }
            for row in &self.snapshot(&n)?.rows {
                let e = &row["room_event"];
                if e.text("kind") != "received" {
                    continue;
                }
                for mid in strings(&e["messages"])? {
                    if let Some(m) = messages.iter_mut().find(|m| {
                        m.text("id") == mid
                            && m.list("targets")
                                .iter()
                                .any(|p| p.as_str() == Some(e.text("participant")))
                    }) {
                        let mut done = strings(&m["received_by"])?;
                        done.push(e.text("participant").to_owned());
                        done.sort();
                        done.dedup();
                        let pending = m
                            .list("pending_for")
                            .iter()
                            .filter(|p| p.as_str() != Some(e.text("participant")))
                            .cloned()
                            .collect::<Vec<_>>();
                        m.set("received_by", done);
                        m.set("pending_for", pending);
                    }
                }
            }
            seen.insert(n.clone());
            current = n;
            next = self.tail_successor(&current)?;
        }
        state.set("messages", messages);
        Ok(())
    }
    pub fn sealed_swaps(&self, id: &str) -> Result<Vec<Value>> {
        Ok(self.status(id, true)?.list("swaps").to_vec())
    }
    pub fn lineage(&self, state: &Value) -> Result<Vec<LineageEntry>> {
        let mut out = Vec::new();
        for old in self.predecessors(state.text("id"), true)? {
            let before = self.status(&old, true)?;
            let mut calls = Vec::new();
            let mut seqs = obj([]);
            for p in before.list("participants") {
                if p.text("parent").is_empty() {
                    continue;
                }
                seqs.set(p.text("participant"), p["seq"].clone());
                let r = &before["call_results"][p.text("participant")];
                if r.is_null() {
                    continue;
                }
                let mut call = p.clone();
                call.set(
                    "state",
                    if r["exit"].as_i64() == Some(0) {
                        "done"
                    } else {
                        "failed"
                    },
                );
                call.set("ended", r["ts"].clone());
                call.set("exit", r["exit"].clone());
                call.set("read", r["read"].clone());
                call.set("attempt", Value::Null);
                call.set("title", p["label"].clone());
                call.set("_predecessor", old.clone());
                calls.push(call);
            }
            out.push(LineageEntry {
                id: old,
                calls,
                publications: before["publications"].clone(),
                call_seqs: seqs,
            });
        }
        Ok(out)
    }
    pub fn predecessor_calls(
        &self,
        state: &Value,
        chain: Option<&[LineageEntry]>,
    ) -> Result<Vec<Value>> {
        let loaded = if chain.is_none() {
            self.lineage(state)?
        } else {
            Vec::new()
        };
        let chain = chain.unwrap_or(&loaded);
        let here: BTreeSet<_> = state
            .list("participants")
            .iter()
            .map(|p| p.text("participant"))
            .collect();
        let mut calls: BTreeMap<String, Value> = BTreeMap::new();
        for e in chain {
            for c in &e.calls {
                if !here.contains(c.text("participant")) {
                    calls
                        .entry(c.text("participant").to_owned())
                        .or_insert_with(|| c.clone());
                }
            }
        }
        let mut calls = calls.into_values().collect::<Vec<_>>();
        calls.sort_by(|a, b| {
            (b.text("ended"), b.number("seq")).cmp(&(a.text("ended"), a.number("seq")))
        });
        Ok(calls)
    }
    pub(crate) fn prior_publication(&self, state: &Value, target: &str) -> Result<Option<Value>> {
        if let Some(p) = state["publications"].get(target) {
            return Ok(Some(p.clone()));
        }
        for old in self.predecessors(state.text("id"), true)? {
            let before = project(&self.snapshot(&old)?.rows)?;
            if let Some(p) = before["publications"].get(target) {
                return Ok(Some(p.clone()));
            }
        }
        Ok(None)
    }
    pub fn publish(
        &self,
        id: &str,
        retry: bool,
        app: App,
        recipient: Option<&str>,
        allow_wakeup: bool,
    ) -> Result<Value> {
        if self.session.child {
            return Err(Error::new("a worker cannot publish room output"));
        }
        if allow_wakeup && app != App::Claude {
            return Err(Error::new("invalid app delivery options"));
        }
        let state = self.status(id, false)?;
        let mut target = "codex".to_owned();
        let mut consumer = None;
        if app == App::Claude {
            let who = recipient
                .ok_or_else(|| Error::new("Claude app publishing needs --to PARTICIPANT"))?;
            let p = member(&state, who)?;
            if p.text("provider") != "claude"
                || p.text("role") != "main"
                || p.text("consumer").is_empty()
            {
                return Err(Error::new(
                    "Claude app delivery needs an enrolled native main",
                ));
            }
            target = format!("claude.{who}");
            consumer = Some(p.text("consumer").to_owned());
            if !allow_wakeup {
                return Ok(obj([
                    ("room", id.into()),
                    ("target", target.into()),
                    (
                        "receipt",
                        obj([
                            ("status", "wakeup_required".into()),
                            ("submitted", false.into()),
                            ("delivery_unknown", false.into()),
                        ]),
                    ),
                    ("deduplicated", false.into()),
                ]));
            }
        }
        let mut lines = vec![
            format!("OMS room: {}", state.text("title")),
            format!("Room: {id}"),
        ];
        for p in state
            .list("participants")
            .iter()
            .filter(|p| p.flag("joined"))
        {
            lines.push(format!(
                "{} / {} / {}",
                p.text("label"),
                p.text("provider"),
                p.text("role")
            ));
        }
        for m in state
            .list("messages")
            .iter()
            .skip(state.list("messages").len().saturating_sub(4))
        {
            lines.push(format!(
                "{} -> {}: {}",
                m.text("sender"),
                m.text("recipient"),
                clean(m.text("text"), 240)
            ));
        }
        lines.push("Consumption is not approval; call exits are not acceptance.".to_owned());
        let text = lines.join("\n");
        let hash = digest(format!("{}{}", text, consumer.as_deref().unwrap_or("")).as_bytes());
        if let Some(prior) = self.prior_publication(&state, &target)?
            && !retry
            && (prior.text("status") == "pending"
                || prior.flag("delivery_unknown")
                || prior.text("digest") == hash && prior.text("status") == "persisted")
        {
            return Ok(obj([
                ("room", id.into()),
                ("target", target.into()),
                ("receipt", prior),
                ("deduplicated", true.into()),
            ]));
        }
        if !self.services.delivery_available(app) {
            return Err(Error::new("app delivery service is unavailable"));
        }
        let mut e = obj([
            ("kind", "publication".into()),
            ("id", format!("publish-{}", unique()?).into()),
            ("digest", hash.into()),
            ("status", "pending".into()),
            ("delivery_unknown", true.into()),
            ("retry", retry.into()),
            ("target", target.clone().into()),
        ]);
        // Intent validation under the append lock serializes concurrent publishers.
        // The captured receiver is rechecked there, so a rebind refuses the intent.
        match consumer.as_deref() {
            Some(c) => self.append_with(id, &e, "App delivery intent", Carry::Receiver(c))?,
            None => self.append(id, &e, "App delivery intent")?,
        };
        self.checkpoint()?;
        let receipt = self.services.deliver(DeliveryRequest {
            repository: &self.repo,
            app,
            text: &text,
            consumer: consumer.as_deref(),
            allow_wakeup,
        })?;
        identifier(&receipt.status, "delivery status")?;
        if receipt.status == "pending" {
            return Err(Error::new(
                "delivery producer returned an incomplete receipt; durable intent remains uncertain",
            ));
        }
        let mut fields = receipt.fields;
        if fields.as_object().is_none() {
            return Err(Error::new(
                "delivery producer returned invalid receipt fields; durable intent remains uncertain",
            ));
        }
        fields.set("status", receipt.status.clone());
        fields.set("delivery_unknown", receipt.delivery_unknown);
        e.set("status", receipt.status.clone());
        e.set("delivery_unknown", receipt.delivery_unknown);
        if let Some(turn) = receipt.turn_id {
            identifier(&turn, "app turn")?;
            e.set("turn_id", turn.clone());
            fields.set("turn_id", turn);
        }
        self.append(id, &e, &format!("App delivery: {}", receipt.status))?;
        Ok(obj([
            ("room", id.into()),
            ("target", target.into()),
            ("receipt", fields),
            ("deduplicated", false.into()),
        ]))
    }
    pub fn scope_overlaps(
        &self,
        id: &str,
        state: &Value,
        caller: &str,
        scopes: &[String],
    ) -> Result<Vec<Value>> {
        let status = if state.get("call_results").is_none() {
            self.status_rows(id, &self.snapshot(id)?.rows)?
        } else {
            state.clone()
        };
        let joined: BTreeSet<_> = state
            .list("participants")
            .iter()
            .filter(|p| p.flag("joined"))
            .map(|p| p.text("participant"))
            .collect();
        let mut found = Vec::new();
        for p in state.list("participants") {
            let who = p.text("participant");
            if !p.flag("joined") || p.list("owns").is_empty() || who == caller {
                continue;
            }
            if !p.text("parent").is_empty() {
                let result = &status["call_results"][who];
                if !joined.contains(p.text("parent"))
                    || result.text("kind") == "call-result"
                    || result.flag("read")
                {
                    continue;
                }
            }
            for theirs in strings(&p["owns"])? {
                if scopes.iter().any(|s| overlaps(s, &theirs)) {
                    found.push(obj([
                        ("participant", who.into()),
                        ("role", p["role"].clone()),
                        (
                            "task_id",
                            p.get("task_id").cloned().unwrap_or_else(|| who.into()),
                        ),
                        ("scope", theirs.into()),
                        ("repo", crate::value::os_value(self.repo.as_os_str())),
                        ("room", id.into()),
                    ]));
                }
            }
        }
        Ok(found)
    }
    pub(crate) fn published_room(&self, state: &Value) -> Result<bool> {
        Ok(state["predecessor"].is_null()
            || state.flag("carried")
            || self.tail_successor(state.text("predecessor"))?.as_deref() == Some(state.text("id")))
    }

    pub fn discover(&self) -> Result<(Vec<Value>, bool)> {
        self.discover_with_byte_limit(MAX_SCAN_BYTES)
    }

    pub(crate) fn discover_with_byte_limit(&self, byte_limit: usize) -> Result<(Vec<Value>, bool)> {
        let Some(store) = &self.store else {
            return Ok((vec![], false));
        };
        store.check()?;
        let (names, mut incomplete) = store.threads.names(MAX_SCAN_ENTRIES)?;
        let mut found = Vec::new();
        let mut bytes = 0;
        let mut active = 0;
        for name in names {
            self.checkpoint()?;
            let Some(name) = name.to_str() else {
                incomplete = true;
                continue;
            };
            let Some(id) = name.strip_suffix(".jsonl") else {
                continue;
            };
            let before_bytes = bytes;
            let failed_read_charge = rustix::fs::statat(
                &store.threads.fd,
                Store::name(id),
                rustix::fs::AtFlags::SYMLINK_NOFOLLOW,
            )
            .ok()
            .map(|s| {
                (s.st_size.max(0) as usize)
                    .min(2 * crate::MAX_ROW)
                    .min(byte_limit.saturating_sub(bytes) + 1)
            })
            .unwrap_or(0);
            let result = (|| {
                identifier(id, "room")?;
                let budget = byte_limit.saturating_sub(bytes);
                if budget == 0 {
                    return Err(Error::new("room discovery byte limit"));
                }
                let cached = self.snapshots.borrow().get(id).cloned();
                if let Some(snapshot) = &cached {
                    store.check()?;
                    let stat = rustix::fs::statat(
                        &store.threads.fd,
                        Store::name(id),
                        rustix::fs::AtFlags::SYMLINK_NOFOLLOW,
                    )
                    .map_err(|_| Error::new("room log unavailable"))?;
                    if stable(&snapshot.stat, &stat) {
                        let mut used = snapshot
                            .ranges
                            .iter()
                            .take(2)
                            .next_back()
                            .map(|r| r.end)
                            .unwrap_or(0);
                        if used > budget {
                            return Err(Error::new("room discovery byte limit"));
                        }
                        bytes += used;
                        if bytes > byte_limit {
                            return Err(Error::new("room discovery byte limit"));
                        }
                        let Some((created, e)) = classify_room_header(id, &snapshot.rows)? else {
                            return Ok(None);
                        };
                        let file_size = snapshot.bytes.len();
                        let tail = &snapshot.bytes[file_size.saturating_sub(TAIL_BYTES)..];
                        let tail_extra = file_size.saturating_sub(used).min(tail.len());
                        if tail_extra > byte_limit.saturating_sub(bytes) {
                            return Err(Error::new("room discovery byte limit"));
                        }
                        bytes += tail_extra;
                        used += tail_extra;
                        if let Some(next) = parse_tail_successor(id, tail, file_size) {
                            return Ok(Some(sealed_room_summary(id, created, e, next)));
                        }
                        let header_rows = &snapshot.rows[..snapshot.rows.len().min(2)];
                        if can_summarize_closed(id, header_rows, e, tail, file_size)? {
                            return Ok(Some(closed_room_summary(id, created, e)));
                        }
                        if active >= MAX_ROOMS {
                            return Err(Error::new("room discovery count limit"));
                        }
                        if snapshot.stat.st_size < 0
                            || (snapshot.stat.st_size as usize).saturating_sub(used)
                                > byte_limit.saturating_sub(bytes)
                        {
                            return Err(Error::new("room discovery byte limit"));
                        }
                        self.checkpoint()?;
                        store.check()?;
                        let after = rustix::fs::statat(
                            &store.threads.fd,
                            Store::name(id),
                            rustix::fs::AtFlags::SYMLINK_NOFOLLOW,
                        )
                        .map_err(|_| Error::new("room discovery log unavailable"))?;
                        if !stable(&snapshot.stat, &after) {
                            return Err(Error::new("room log changed"));
                        }
                        bytes += snapshot.bytes.len().saturating_sub(used);
                        let state = project(&snapshot.rows)?;
                        if !self.published_room(&state)? {
                            return Ok(None);
                        }
                        active += 1;
                        return Ok(Some(state));
                    }
                }
                store.check()?;
                let (mut reader, opened) =
                    crate::storage::LogReader::open_pinned(&store.threads, Store::name(id))?;
                let first = reader.read_prefix(&opened, budget.min(2 * crate::MAX_ROW))?;
                store.check()?;
                let header = parse_header_lines(id, &first)?;
                let mut used = first.len();
                bytes += used;
                if bytes > byte_limit {
                    return Err(Error::new("room discovery byte limit"));
                }
                let Some((created, e)) = classify_room_header(id, &header)? else {
                    return Ok(None);
                };
                if opened.st_size < 0 {
                    return Err(Error::new("room discovery byte limit"));
                }
                let file_size = opened.st_size as usize;
                let tail_extra = file_size.saturating_sub(used).min(TAIL_BYTES);
                if tail_extra > byte_limit.saturating_sub(bytes) {
                    return Err(Error::new("room discovery byte limit"));
                }
                store.check()?;
                let tail = reader.read_tail(&opened, TAIL_BYTES)?;
                bytes += tail_extra;
                used += tail_extra;
                store.check()?;
                if let Some(next) = parse_tail_successor(id, &tail, file_size) {
                    return Ok(Some(sealed_room_summary(id, created, e, next)));
                }
                if can_summarize_closed(id, &header, e, &tail, file_size)? {
                    return Ok(Some(closed_room_summary(id, created, e)));
                }
                if active >= MAX_ROOMS {
                    return Err(Error::new("room discovery count limit"));
                }
                if file_size.saturating_sub(used) > byte_limit.saturating_sub(bytes) {
                    return Err(Error::new("room discovery byte limit"));
                }
                self.checkpoint()?;
                store.check()?;
                let tail_offset = opened.st_size as usize - tail.len();
                // A growing inode may also have changed bytes we just probed.
                let snap = if let Some(old) = cached.filter(|old| {
                    same(&old.stat, &opened)
                        && old.stat.st_size < opened.st_size
                        && old.bytes.starts_with(&first)
                        && old
                            .bytes
                            .get(tail_offset..)
                            .is_none_or(|previous_tail| tail.starts_with(previous_tail))
                }) {
                    reader.refresh_pinned(&old, &opened)?
                } else {
                    let raw = reader.read_all(&opened)?;
                    Snapshot::decode(id, raw, opened)?
                };
                drop(reader);
                store.check()?;
                let snap = Arc::new(snap);
                self.snapshots
                    .borrow_mut()
                    .insert(id.to_owned(), Arc::clone(&snap));
                bytes += snap.bytes.len().saturating_sub(used);
                let state = project(&snap.rows)?;
                if !self.published_room(&state)? {
                    return Ok(None);
                }
                active += 1;
                Ok(Some(state))
            })();
            match result {
                Ok(Some(state)) => found.push(state),
                Ok(None) => (),
                Err(_) => {
                    incomplete = true;
                    bytes = bytes.max(before_bytes.saturating_add(failed_read_charge));
                    if bytes >= byte_limit || active >= MAX_ROOMS {
                        break;
                    }
                }
            }
        }
        found.sort_by(|a, b| a.text("id").cmp(b.text("id")));
        Ok((found, incomplete))
    }
    fn selection_scan(
        &self,
        consumer: &str,
        byte_limit: usize,
    ) -> Result<(Vec<Value>, bool, bool)> {
        let Some(store) = &self.store else {
            return Ok((vec![], false, false));
        };
        store.check()?;
        let (names, mut incomplete) = store.threads.names(MAX_SCAN_ENTRIES)?;
        let mut states = Vec::new();
        let mut bytes = 0usize;
        let mut streamed = 0usize;
        let mut active = 0usize;
        let mut possibly_enrolled = false;
        let filter = consumer.len() == 32
            && consumer
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
        let prefilter = filter
            .then(|| {
                regex::bytes::RegexBuilder::new(&format!(r"{}|\\u00(?:3[0-9]|6[1-6])", consumer))
                    .unicode(false)
                    .build()
                    .ok()
            })
            .flatten();
        for name in names {
            self.checkpoint()?;
            let Some(name) = name.to_str() else {
                incomplete = true;
                continue;
            };
            let Some(id) = name.strip_suffix(".jsonl") else {
                continue;
            };
            let result = (|| -> Result<()> {
                identifier(id, "room")?;
                store.check()?;
                let (mut reader, opened) =
                    crate::storage::LogReader::open_pinned(&store.threads, Store::name(id))?;
                let remaining = byte_limit.saturating_sub(bytes);
                if remaining == 0 {
                    return Err(Error::new("room discovery byte limit"));
                }
                let first = reader.read_prefix(&opened, remaining.min(2 * crate::MAX_ROW))?;
                bytes += first.len();
                store.check()?;
                let header = parse_header_lines(id, &first)?;
                let Some((created, event)) = classify_room_header(id, &header)? else {
                    return Ok(());
                };
                let tail_len = (opened.st_size as usize).min(TAIL_BYTES);
                if tail_len > byte_limit.saturating_sub(bytes) {
                    return Err(Error::new("room discovery byte limit"));
                }
                let tail = reader.read_tail(&opened, TAIL_BYTES)?;
                bytes += tail.len();
                store.check()?;
                if let Some(next) = parse_tail_successor(id, &tail, opened.st_size as usize) {
                    states.push(sealed_room_summary(id, created, event, next));
                    return Ok(());
                }
                for row in &header {
                    event_shape(row.get("room_event").unwrap_or(&obj([])))?;
                    if row.get("text").is_some_and(|v| !v.is_string()) {
                        return Err(Error::new("invalid room text"));
                    }
                }
                let first_is_created = header[0]["room_event"].text("kind") == "created";
                if !first_is_created
                    && event["predecessor"].is_null()
                    && parse_tail_closed(id, &tail, opened.st_size as usize)
                {
                    possibly_enrolled = true;
                    return Ok(());
                }
                if active >= MAX_ROOMS {
                    return Err(Error::new("room discovery count limit"));
                }
                // Only complete, stable logs without a possible match can skip decoding.
                if !first_is_created
                    && let Some(pattern) = &prefilter
                    && reader.prefilter_complete(
                        &opened,
                        pattern,
                        consumer.len() - 1,
                        &mut streamed,
                        MAX_SELECTION_STREAM_BYTES,
                    )?
                {
                    store.check()?;
                    if !event["predecessor"].is_null() {
                        if TAIL_BYTES > byte_limit.saturating_sub(bytes) {
                            return Err(Error::new("room discovery byte limit"));
                        }
                        bytes += TAIL_BYTES;
                    }
                    active += 1;
                    return Ok(());
                }
                let size = opened.st_size as usize;
                if size > byte_limit.saturating_sub(bytes) {
                    return Err(Error::new("room discovery byte limit"));
                }
                self.checkpoint()?;
                let raw = reader.read_all(&opened)?;
                bytes += raw.len();
                store.check()?;
                let snapshot = Arc::new(Snapshot::decode(id, raw, opened)?);
                self.snapshots
                    .borrow_mut()
                    .insert(id.to_owned(), Arc::clone(&snapshot));
                let state = project(&snapshot.rows)?;
                if !state["predecessor"].is_null() && !state.flag("carried") {
                    if TAIL_BYTES > byte_limit.saturating_sub(bytes) {
                        return Err(Error::new("room discovery byte limit"));
                    }
                    bytes += TAIL_BYTES;
                }
                if self.published_room(&state)? {
                    active += 1;
                    states.push(state);
                }
                Ok(())
            })();
            if result.is_err() {
                incomplete = true;
                break;
            }
        }
        Ok((states, incomplete, possibly_enrolled))
    }

    pub fn list(&self) -> Result<Value> {
        let (states, incomplete) = self.discover()?;
        let mut rooms = Vec::new();
        for s in states {
            let mut r = obj([]);
            for k in ["id", "title", "owner", "closed"] {
                r.set(k, s[k].clone());
            }
            if !s.flag("summarized") {
                r.set("message_count", s.list("messages").len());
            }
            if s.flag("sealed") {
                r.set("successor", s["successor"].clone());
            }
            rooms.push(r);
        }
        Ok(obj([
            ("rooms", rooms.into()),
            ("scan_limit", MAX_ROOMS.into()),
            ("incomplete", incomplete.into()),
        ]))
    }
    pub fn selected(
        &self,
        consumer: Option<&str>,
        preferred: Option<&str>,
        who: Option<&str>,
    ) -> Result<(Selection, Option<Value>)> {
        if let Some(id) = preferred {
            let id = self.resolve(identifier(id, "room")?)?;
            let state = project(&self.snapshot(&id)?.rows)?;
            if state.flag("closed") {
                return Ok((Selection::None, Some(state)));
            }
            let p = if let Some(who) = who {
                Some(member(&state, who)?)
            } else {
                state
                    .list("participants")
                    .iter()
                    .find(|p| consumer.is_some_and(|c| p.text("consumer") == c) && p.flag("joined"))
            };
            let found = p
                .map(|p| Selection::Bound {
                    room: id,
                    participant: p.text("participant").to_owned(),
                })
                .unwrap_or(Selection::None);
            return Ok((found, Some(state)));
        }
        let Some(consumer) = consumer else {
            return Ok((Selection::None, None));
        };
        self.selected_with_byte_limit(consumer, MAX_SCAN_BYTES)
    }

    fn selected_with_byte_limit(
        &self,
        consumer: &str,
        byte_limit: usize,
    ) -> Result<(Selection, Option<Value>)> {
        let (states, incomplete, possibly_enrolled) = self.selection_scan(consumer, byte_limit)?;
        if incomplete {
            return Ok((Selection::Ambiguous, None));
        }
        let mut enrolled = possibly_enrolled;
        let mut candidates = Vec::new();
        for s in states {
            enrolled |= s
                .list("participants")
                .iter()
                .any(|p| p.text("consumer") == consumer || p.text("initial_consumer") == consumer);
            if s.flag("closed") || s.flag("sealed") {
                continue;
            }
            for p in s.list("participants") {
                if p.flag("joined") && p.text("consumer") == consumer {
                    candidates.push((
                        s.text("id").to_owned(),
                        p.text("participant").to_owned(),
                        s.clone(),
                    ));
                }
            }
        }
        if candidates.len() == 1 {
            let (room, participant, state) = candidates.remove(0);
            Ok((Selection::Bound { room, participant }, Some(state)))
        } else {
            Ok((
                if enrolled {
                    Selection::Ambiguous
                } else {
                    Selection::None
                },
                None,
            ))
        }
    }
    pub fn remind(&self, id: &str, who: &str) -> Result<Vec<Value>> {
        let id = self.resolve(id)?;
        let state = project(&self.snapshot(&id)?.rows)?;
        let mut seen: BTreeSet<String> = state
            .list("messages")
            .iter()
            .map(|m| m.text("id").to_owned())
            .collect();
        let mut sent = Vec::new();
        let mut attempts = 0;
        if seen.len() >= MAX_MESSAGES {
            return Ok(sent);
        }
        for mut q in open_questions(&state, None, Some(who)) {
            let age = q.number("age");
            let tier = if age >= SECOND_REMINDER_AFTER {
                2
            } else if age >= ASKER_AFTER {
                1
            } else {
                0
            };
            let mid = reminder_id(q.text("id"), tier);
            if tier == 0 || q.text("recipient") == "all" || seen.contains(&mid) {
                continue;
            }
            if attempts >= MAX_REMINDERS {
                break;
            }
            attempts += 1;
            let text = format!(
                "Reminder: open question {} ({} min)",
                q.text("id"),
                age / 60
            );
            if self
                .send(
                    &id,
                    Send {
                        sender: who,
                        recipient: q.text("recipient"),
                        text: &text,
                        kind: "note",
                        reply_to: None,
                        message_id: Some(&mid),
                        linked: false,
                        quiet: false,
                    },
                )
                .is_ok()
            {
                seen.insert(mid.clone());
                q.set("reminder", mid);
                sent.push(q);
            }
        }
        Ok(sent)
    }
    pub fn read_call_mail(
        &self,
        id: &str,
        who: &str,
        consumed: Option<&[String]>,
    ) -> Result<Value> {
        if self.session.child
            || self.session.participant.as_deref() != Some(who)
            || self.session.admitted_participant.as_deref() != Some(who)
        {
            return Err(Error::new(
                "read-call mail consumption requires the admitted parent dispatcher",
            ));
        }
        let id = self.resolve(id)?;
        if !self.bound(&id)? {
            return Err(Error::new(
                "read-call mail does not belong to the inherited room",
            ));
        }
        let state = project(&self.snapshot(&id)?.rows)?;
        let p = member(&state, who)?;
        if p.text("role") == "main" || p.text("parent").is_empty() {
            return Err(Error::new(
                "read-call mail requires an admitted child participant",
            ));
        }
        let Some(consumed) = consumed else {
            return Ok(self.updates(&id, who, "", 8192, 50)?["turns"].clone());
        };
        if consumed.len() > MAX_MESSAGES {
            return Err(Error::new(
                "read-call consumption requires bounded captured message ids",
            ));
        }
        for mid in consumed {
            identifier(mid, "message")?;
        }
        let captured: BTreeSet<_> = consumed.iter().map(String::as_str).collect();
        let selected = unread_messages(&state, who)?
            .iter()
            .filter(|m| captured.contains(m.text("id")))
            .map(|m| m.text("id").to_owned())
            .collect::<Vec<_>>();
        if !selected.is_empty() {
            self.acknowledge(&id, who, &selected)?;
        }
        Ok(selected.len().into())
    }
}
fn classify_room_header<'v>(
    id: &str,
    header: &'v [Value],
) -> Result<Option<(&'v Value, &'v Value)>> {
    if header.first().is_none_or(|r| r.text("thread") != id) {
        return Err(Error::new("invalid discovery header"));
    }
    let Some(created) = header.get(1) else {
        return Ok(None);
    };
    let e = &created["room_event"];
    if e.is_null() || e.as_object().is_some_and(Vec::is_empty) {
        return Ok(None);
    }
    if e.text("kind") != "created" {
        return Err(Error::new("missing room creation event"));
    }
    Ok(Some((created, e)))
}

fn parse_header_lines(id: &str, first: &[u8]) -> Result<Vec<Value>> {
    let mut out = Vec::new();
    for line in first.split_inclusive(|b| *b == b'\n').take(2) {
        if !line.ends_with(b"\n") || line.len() > crate::MAX_ROW {
            return Err(Error::new("room header is oversized or incomplete"));
        }
        let r = crate::value::parse(line, crate::MAX_ROW)?;
        if r.as_object().is_none()
            || r.text("thread") != id
            || r["seq"].as_i64().is_none()
            || r.get("room_event").is_some_and(|e| e.as_object().is_none())
        {
            return Err(Error::new("invalid room header"));
        }
        out.push(r);
    }
    Ok(out)
}

fn parse_tail_successor(id: &str, tail: &[u8], file_size: usize) -> Option<String> {
    if tail.is_empty() || !tail.ends_with(b"\n") {
        return None;
    }
    let start = tail[..tail.len() - 1]
        .iter()
        .rposition(|b| *b == b'\n')
        .map(|i| i + 1)
        .unwrap_or(0);
    if start == 0 && file_size > tail.len() {
        return None;
    }
    let row = crate::value::parse(&tail[start..], TAIL_BYTES).ok()?;
    let e = &row["room_event"];
    if row.text("thread") == id
        && e.text("kind") == "successor"
        && identifier(e.text("target"), "room").is_ok()
    {
        Some(e.text("target").to_owned())
    } else {
        None
    }
}

fn parse_tail_closed(id: &str, tail: &[u8], file_size: usize) -> bool {
    if tail.is_empty() || !tail.ends_with(b"\n") {
        return false;
    }
    let mut lines = tail.split_inclusive(|b| *b == b'\n');
    if file_size > tail.len() {
        lines.next();
    }
    let mut closed = false;
    for line in lines {
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let Ok(row) = crate::value::parse(line, TAIL_BYTES) else {
            return false;
        };
        if row.as_object().is_none()
            || row.text("thread") != id
            || row["seq"].as_i64().is_none()
            || row
                .get("room_event")
                .is_some_and(|e| event_shape(e).is_err())
            || row.get("text").is_some_and(|v| !v.is_string())
        {
            return false;
        }
        closed |= row.text("role") == "closed" || row["room_event"].text("kind") == "closed";
    }
    closed
}

fn can_summarize_closed(
    id: &str,
    header: &[Value],
    event: &Value,
    tail: &[u8],
    file_size: usize,
) -> Result<bool> {
    for row in header {
        event_shape(row.get("room_event").unwrap_or(&obj([])))?;
        if row.get("text").is_some_and(|v| !v.is_string()) {
            return Err(Error::new("invalid room text"));
        }
    }
    let first_is_created = header
        .first()
        .is_some_and(|row| row["room_event"].text("kind") == "created");
    Ok(!first_is_created
        && event["predecessor"].is_null()
        && parse_tail_closed(id, tail, file_size))
}

fn room_summary(
    id: &str,
    created: &Value,
    event: &Value,
    successor: Value,
    closed: bool,
    sealed: bool,
) -> Value {
    obj([
        ("schema", 1u64.into()),
        ("kind", "oms-room".into()),
        ("id", id.into()),
        ("title", created["text"].clone()),
        ("task_id", event["task_id"].clone()),
        ("creator", event["participant"].clone()),
        ("predecessor", event["predecessor"].clone()),
        ("successor", successor),
        ("owner", Value::Null),
        ("closed", closed.into()),
        ("sealed", sealed.into()),
        ("participants", array([])),
        ("messages", array([])),
        ("publication", Value::Null),
        ("publications", obj([])),
        ("delivery", DELIVERY.into()),
    ])
}

fn sealed_room_summary(id: &str, created: &Value, event: &Value, next: String) -> Value {
    room_summary(id, created, event, next.into(), false, true)
}

fn closed_room_summary(id: &str, created: &Value, event: &Value) -> Value {
    let mut summary = room_summary(id, created, event, Value::Null, true, false);
    summary.set("summarized", true);
    summary
}

fn truncate_text(v: &Value, limit: usize) -> Value {
    if let Some(s) = v.as_str() {
        s.chars().take(limit).collect::<String>().into()
    } else {
        match v {
            Value::String(b) => {
                let mut end = 0;
                for _ in 0..limit {
                    if end >= b.len() {
                        break;
                    }
                    end += match b[end] {
                        0..=127 => 1,
                        194..=223 => 2,
                        224..=239 => 3,
                        _ => 4,
                    };
                }
                Value::String(b[..end.min(b.len())].to_vec())
            }
            _ => "".into(),
        }
    }
}

fn check_turn_text(text: &str) -> Result<()> {
    if !crate::outbound_clean(text.as_bytes())? {
        return Err(Error::new(
            "turn looks sensitive; it would be replayed into other agents' prompts",
        ));
    }
    Ok(())
}

fn turn_text(text: &str) -> String {
    let text = text.trim_end_matches(['\r', '\n']);
    let budget = std::env::var("OMS_THREAD_TURN_BYTES")
        .ok()
        .and_then(|v| v.trim().parse::<i64>().ok())
        .map(|n| n.clamp(1, 32768) as usize)
        .unwrap_or(4000);
    if text.len() <= budget {
        return text.to_owned();
    }
    let mut start = text.len() - budget;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    format!(
        "[earlier output truncated: see artifact]\n{}",
        &text[start..]
    )
}

#[cfg(test)]
mod optimization_tests {
    use super::*;

    #[test]
    fn selection_decodes_when_first_row_is_created() {
        struct Fixture;
        impl Services for Fixture {
            fn canonical_provider(&self, value: &str) -> Result<String> {
                Ok(value.to_owned())
            }
            fn state_repository(&self, path: &Path) -> Result<PathBuf> {
                Ok(path.to_owned())
            }
        }
        for closed in [true, false] {
            let root =
                std::env::temp_dir().join(format!("oms-selection-first-{}", unique().unwrap()));
            std::fs::create_dir(&root).unwrap();
            let stop = AtomicBool::new(false);
            let room = Room::open(&root, Session::default(), &Fixture, &stop, true, false).unwrap();
            for id in ["candidate", "other"] {
                room.create(Some(id), "Room", None, Some("owner"), None)
                    .unwrap();
            }
            let mut join = Join::new("owner", "codex");
            join.native_session = Some("consumer-session".into());
            room.join("candidate", join).unwrap();
            if closed {
                room.close("other", "owner").unwrap();
            }
            let path = root.join(".oms/threads/other.jsonl");
            let original = std::fs::read(&path).unwrap();
            let mut rows: Vec<Value> = original
                .split_inclusive(|b| *b == b'\n')
                .map(|line| crate::value::parse(line, crate::MAX_ROW).unwrap())
                .collect();
            let mut event = rows[1]["room_event"].clone();
            event.set("predecessor", "missing");
            rows[0].set("room_event", event);
            let mut raw = Vec::new();
            for row in &rows {
                raw.extend(crate::value::encode(row, false, false).unwrap());
                raw.push(b'\n');
            }
            std::fs::write(&path, raw).unwrap();
            let consumer = &digest(b"consumer-session")[..32];
            assert_eq!(
                room.selected(Some(consumer), None, None).unwrap().0,
                Selection::Ambiguous
            );
            std::fs::remove_dir_all(&root).unwrap();
        }
    }

    #[test]
    fn selection_skips_closed_rooms_conservatively() {
        struct Fixture;
        impl Services for Fixture {
            fn canonical_provider(&self, value: &str) -> Result<String> {
                Ok(value.to_owned())
            }
            fn state_repository(&self, path: &Path) -> Result<PathBuf> {
                Ok(path.to_owned())
            }
        }
        let root = std::env::temp_dir().join(format!("oms-selection-{}", unique().unwrap()));
        std::fs::create_dir(&root).unwrap();
        let stop = AtomicBool::new(false);
        let room = Room::open(&root, Session::default(), &Fixture, &stop, true, false).unwrap();
        let make = |id: &str, closed: bool| {
            room.create(Some(id), "Room", None, Some("owner"), None)
                .unwrap();
            let mut join = Join::new("owner", "codex");
            join.native_session = Some("consumer-session".into());
            room.join(id, join).unwrap();
            if closed {
                room.close(id, "owner").unwrap();
            }
        };
        for n in 0..65 {
            make(&format!("closed-{n:03}"), true);
        }
        make("open", false);
        let consumer = &digest(b"consumer-session")[..32];
        let expected = Selection::Bound {
            room: "open".into(),
            participant: "owner".into(),
        };
        assert_eq!(
            room.selected(Some(consumer), None, None).unwrap().0,
            expected
        );
        let before = room.list().unwrap();
        assert!(!before.flag("incomplete"));
        assert_eq!(before.list("rooms").len(), 66);
        assert_eq!(room.list().unwrap(), before);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn selection_budget_and_tail_validation() {
        struct Fixture;
        impl Services for Fixture {
            fn canonical_provider(&self, value: &str) -> Result<String> {
                Ok(value.to_owned())
            }
            fn state_repository(&self, path: &Path) -> Result<PathBuf> {
                Ok(path.to_owned())
            }
        }
        let root = std::env::temp_dir().join(format!("oms-selection-budget-{}", unique().unwrap()));
        std::fs::create_dir(&root).unwrap();
        let stop = AtomicBool::new(false);
        let room = Room::open(&root, Session::default(), &Fixture, &stop, true, false).unwrap();
        for id in ["closed-a", "closed-b", "open"] {
            room.create(Some(id), "Room", None, Some("owner"), None)
                .unwrap();
            let mut join = Join::new("owner", "codex");
            join.native_session = Some("consumer-session".into());
            room.join(id, join).unwrap();
            if id != "open" {
                let path = root.join(format!(".oms/threads/{id}.jsonl"));
                use std::io::Write;
                let mut file = std::fs::OpenOptions::new().append(true).open(path).unwrap();
                for _ in 0..20 {
                    writeln!(file, "{}", " ".repeat(1023)).unwrap();
                }
                drop(file);
                room.close(id, "owner").unwrap();
            }
        }
        let consumer = &digest(b"consumer-session")[..32];
        let bound = Selection::Bound {
            room: "open".into(),
            participant: "owner".into(),
        };
        let limit = 30_000;
        let (discovered, incomplete) = room.discover_with_byte_limit(limit).unwrap();
        assert!(!incomplete);
        assert_eq!(discovered.len(), 3);
        for id in ["closed-a", "closed-b"] {
            let r = discovered.iter().find(|r| r.text("id") == id).unwrap();
            assert!(r.flag("closed"));
            assert!(r.flag("summarized"));
        }
        room.snapshots.borrow_mut().clear();
        let (cold_discovered, incomplete) = room.discover_with_byte_limit(limit).unwrap();
        assert!(!incomplete);
        assert_eq!(cold_discovered.len(), 3);
        assert!(!room.snapshots.borrow().contains_key("closed-a"));
        assert!(!room.snapshots.borrow().contains_key("closed-b"));
        room.snapshots.borrow_mut().clear();
        assert_eq!(
            room.selected_with_byte_limit(consumer, limit).unwrap().0,
            bound
        );
        assert_eq!(
            room.selected_with_byte_limit(consumer, 1).unwrap().0,
            Selection::Ambiguous
        );
        assert!(room.snapshots.borrow().contains_key("open"));
        room.create(Some("open-two"), "Second", None, Some("owner"), None)
            .unwrap();
        let mut second = Join::new("owner", "codex");
        second.native_session = Some("consumer-session".into());
        room.join("open-two", second).unwrap();
        assert_eq!(
            room.selected_with_byte_limit(consumer, 50_000).unwrap().0,
            Selection::Ambiguous
        );
        let only_closed = room.selected_with_byte_limit("absent", 50_000).unwrap().0;
        assert_eq!(only_closed, Selection::Ambiguous);
        let closed_path = root.join(".oms/threads/closed-a.jsonl");
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&closed_path)
            .unwrap();
        for seq in 0..100 {
            writeln!(file, "{{\"thread\":\"closed-a\",\"seq\":{},\"text\":\"{}\",\"room_event\":{{\"kind\":\"received\",\"participant\":\"owner\",\"messages\":[]}}}}", seq + 100, "x".repeat(100)).unwrap();
        }
        drop(file);
        assert_eq!(
            room.selected_with_byte_limit("absent", 100_000).unwrap().0,
            Selection::Ambiguous
        );
        let (states, incomplete, _) = room.selection_scan("absent", 100_000).unwrap();
        assert!(!incomplete);
        assert!(
            states
                .iter()
                .any(|state| state.text("id") == "closed-a" && state.flag("closed"))
        );
        let bytes = std::fs::read(&closed_path).unwrap();
        assert!(!parse_tail_closed(
            "closed-a",
            &bytes[bytes.len() - TAIL_BYTES..],
            bytes.len()
        ));
        let row = |text: &str| format!("{{\"thread\":\"room\",\"seq\":1,\"text\":\"{text}\"}}\n");
        assert!(!parse_tail_closed(
            "room",
            row("closed").as_bytes(),
            row("closed").len()
        ));
        let valid = b"{\"thread\":\"room\",\"seq\":1,\"role\":\"closed\"}\n";
        assert!(parse_tail_closed("room", valid, valid.len()));
        let mut corrupt = valid.to_vec();
        corrupt.extend_from_slice(b"{broken}\n");
        assert!(!parse_tail_closed("room", &corrupt, corrupt.len()));
        corrupt.pop();
        assert!(!parse_tail_closed("room", &corrupt, corrupt.len()));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn discover_summarizes_tail_closed_rooms_and_preserves_guards() {
        use std::io::Write;

        struct Fixture;
        impl Services for Fixture {
            fn canonical_provider(&self, value: &str) -> Result<String> {
                Ok(value.to_owned())
            }
            fn state_repository(&self, path: &Path) -> Result<PathBuf> {
                Ok(path.to_owned())
            }
        }

        let root = std::env::temp_dir().join(format!("oms-discover-closed-{}", unique().unwrap()));
        std::fs::create_dir(&root).unwrap();
        let result = std::panic::catch_unwind(|| {
            let stop = AtomicBool::new(false);
            let main_dir = root.join("main");
            std::fs::create_dir(&main_dir).unwrap();
            let writer =
                Room::open(&main_dir, Session::default(), &Fixture, &stop, true, false).unwrap();

            let pad_before_close = |dir: &Path, id: &str| {
                let path = dir.join(format!(".oms/threads/{id}.jsonl"));
                let mut file = std::fs::OpenOptions::new().append(true).open(path).unwrap();
                for _ in 0..25 {
                    writeln!(file, "{}", " ".repeat(1023)).unwrap();
                }
            };

            let closed_ids = ["closed-1", "closed-2", "closed-3"];
            for id in closed_ids {
                writer
                    .create(Some(id), "Closed Room", None, Some("owner"), None)
                    .unwrap();
                writer.join(id, Join::new("owner", "codex")).unwrap();
                pad_before_close(&main_dir, id);
                writer.close(id, "owner").unwrap();
            }

            writer
                .create(Some("open-room"), "Open Room", None, Some("owner"), None)
                .unwrap();
            let mut main_join = Join::new("owner", "codex");
            main_join.role = "main".into();
            writer.join("open-room", main_join).unwrap();
            let mut worker_join = Join::new("helper", "codex");
            worker_join.role = "worker".into();
            writer.join("open-room", worker_join).unwrap();
            writer
                .send("open-room", Send::note("owner", "helper", "hello"))
                .unwrap();

            // 1. Completeness under small budget: padded closed rooms summarize without decoding.
            let reader =
                Room::open(&main_dir, Session::default(), &Fixture, &stop, false, false).unwrap();
            let (rooms, incomplete) = reader.discover_with_byte_limit(32_000).unwrap();
            assert!(!incomplete);
            assert_eq!(rooms.len(), 4);
            for id in closed_ids {
                let r = rooms.iter().find(|r| r.text("id") == id).unwrap();
                assert!(r.flag("closed"), "{id}");
                assert!(!r.flag("sealed"), "{id}");
                assert!(r.flag("summarized"), "{id}");
                assert!(r["owner"].is_null(), "{id}");
                assert!(r["successor"].is_null(), "{id}");
                assert!(r.list("participants").is_empty(), "{id}");
                assert!(r.list("messages").is_empty(), "{id}");
                assert!(!reader.snapshots.borrow().contains_key(id), "{id}");
            }
            let open = rooms.iter().find(|r| r.text("id") == "open-room").unwrap();
            assert!(!open.flag("closed"));
            assert!(!open.flag("sealed"));
            assert!(!open.flag("summarized"));
            assert_eq!(open.text("owner"), "owner");
            assert_eq!(open.list("messages").len(), 1);
            assert!(reader.snapshots.borrow().contains_key("open-room"));

            // 2. Tail bytes are charged to the budget in the cold path.
            let cold_small =
                Room::open(&main_dir, Session::default(), &Fixture, &stop, false, false).unwrap();
            assert!(cold_small.discover_with_byte_limit(12_000).unwrap().1);

            // 3. Cached path does not double-charge tail bytes.
            let cached_reader =
                Room::open(&main_dir, Session::default(), &Fixture, &stop, false, false).unwrap();
            let mut exact_cost = cached_reader.snapshot("open-room").unwrap().bytes.len();
            for id in closed_ids {
                let snap = cached_reader.snapshot(id).unwrap();
                let header_end = snap
                    .ranges
                    .iter()
                    .take(2)
                    .next_back()
                    .map(|r| r.end)
                    .unwrap_or(0);
                let tail_extra = snap.bytes.len().saturating_sub(header_end).min(TAIL_BYTES);
                exact_cost += header_end + tail_extra;
            }
            let (cached_rooms, incomplete) =
                cached_reader.discover_with_byte_limit(exact_cost).unwrap();
            assert!(!incomplete);
            assert_eq!(cached_rooms.len(), 4);
            for id in closed_ids {
                let r = cached_rooms.iter().find(|r| r.text("id") == id).unwrap();
                assert!(r.flag("closed"));
                assert!(r.flag("summarized"));
            }
            assert!(
                cached_reader
                    .discover_with_byte_limit(exact_cost - 1)
                    .unwrap()
                    .1
            );

            // 4. Room::list omits message_count for summarized rooms and keeps it for decoded rooms.
            let listed = reader.list().unwrap();
            assert!(!listed.flag("incomplete"));
            for id in closed_ids {
                let r = listed
                    .list("rooms")
                    .iter()
                    .find(|r| r.text("id") == id)
                    .unwrap();
                assert!(r.flag("closed"), "{id}");
                assert!(r.get("message_count").is_none(), "{id}");
            }
            let listed_open = listed
                .list("rooms")
                .iter()
                .find(|r| r.text("id") == "open-room")
                .unwrap();
            assert_eq!(
                listed_open.get("message_count").and_then(Value::as_u64),
                Some(1)
            );

            // 5. Closed room with a predecessor keeps full decode path (no summary).
            let pred_dir = root.join("pred");
            std::fs::create_dir(&pred_dir).unwrap();
            let pred_writer =
                Room::open(&pred_dir, Session::default(), &Fixture, &stop, true, false).unwrap();
            pred_writer
                .create(Some("pred-room"), "Pred", None, Some("owner"), None)
                .unwrap();
            let mut pred_join = Join::new("owner", "codex");
            pred_join.role = "main".into();
            pred_writer.join("pred-room", pred_join).unwrap();
            let succ_id = pred_writer.rollover("pred-room", Some("owner")).unwrap();
            pad_before_close(&pred_dir, &succ_id);
            pred_writer.close(&succ_id, "owner").unwrap();

            let pred_reader =
                Room::open(&pred_dir, Session::default(), &Fixture, &stop, false, false).unwrap();
            assert!(pred_reader.discover_with_byte_limit(15_000).unwrap().1);
            let (pred_full, incomplete) = pred_reader.discover_with_byte_limit(100_000).unwrap();
            assert!(!incomplete);
            let succ = pred_full.iter().find(|r| r.text("id") == succ_id).unwrap();
            assert!(succ.flag("closed"));
            assert!(!succ.flag("summarized"));
            assert!(pred_reader.snapshots.borrow().contains_key(&succ_id));
            let pred_list = pred_reader.list().unwrap();
            let listed_succ = pred_list
                .list("rooms")
                .iter()
                .find(|r| r.text("id") == succ_id)
                .unwrap();
            assert!(listed_succ.get("message_count").is_some());

            // 6a. Closed room with malformed header (non-string text) is not summarized.
            let bad_dir = root.join("bad-header");
            std::fs::create_dir(&bad_dir).unwrap();
            let bad_writer =
                Room::open(&bad_dir, Session::default(), &Fixture, &stop, true, false).unwrap();
            bad_writer
                .create(Some("bad-hdr"), "Bad", None, Some("owner"), None)
                .unwrap();
            pad_before_close(&bad_dir, "bad-hdr");
            bad_writer.close("bad-hdr", "owner").unwrap();
            let bad_path = bad_dir.join(".oms/threads/bad-hdr.jsonl");
            let original = std::fs::read(&bad_path).unwrap();
            let mut lines: Vec<Vec<u8>> = original
                .split_inclusive(|b| *b == b'\n')
                .map(|l| l.to_vec())
                .collect();
            let mut row0 = crate::value::parse(&lines[0], crate::MAX_ROW).unwrap();
            row0.set("text", 123u64);
            let mut encoded0 = crate::value::encode(&row0, false, false).unwrap();
            encoded0.push(b'\n');
            lines[0] = encoded0;
            let raw_bad: Vec<u8> = lines.into_iter().flatten().collect();
            std::fs::write(&bad_path, &raw_bad).unwrap();

            let bad_reader =
                Room::open(&bad_dir, Session::default(), &Fixture, &stop, false, false).unwrap();
            let (bad_found, incomplete) = bad_reader.discover_with_byte_limit(100_000).unwrap();
            assert!(incomplete);
            assert!(bad_found.is_empty());
            let bad_stat = crate::storage::LogReader::open_pinned(
                &bad_reader.storage().unwrap().threads,
                Store::name("bad-hdr"),
            )
            .unwrap()
            .1;
            let bad_snap = Arc::new(Snapshot::decode("bad-hdr", raw_bad, bad_stat).unwrap());
            bad_reader
                .snapshots
                .borrow_mut()
                .insert("bad-hdr".into(), bad_snap);
            let (bad_cached_found, incomplete) =
                bad_reader.discover_with_byte_limit(100_000).unwrap();
            assert!(incomplete);
            assert!(bad_cached_found.is_empty());

            // 6b. Closed room whose first row has room_event.kind == "created" is not summarized.
            let first_created_dir = root.join("first-created");
            std::fs::create_dir(&first_created_dir).unwrap();
            let fc_writer = Room::open(
                &first_created_dir,
                Session::default(),
                &Fixture,
                &stop,
                true,
                false,
            )
            .unwrap();
            fc_writer
                .create(Some("fc-room"), "First Created", None, Some("owner"), None)
                .unwrap();
            pad_before_close(&first_created_dir, "fc-room");
            fc_writer.close("fc-room", "owner").unwrap();
            let fc_path = first_created_dir.join(".oms/threads/fc-room.jsonl");
            let fc_original = std::fs::read(&fc_path).unwrap();
            let mut fc_lines: Vec<Vec<u8>> = fc_original
                .split_inclusive(|b| *b == b'\n')
                .map(|l| l.to_vec())
                .collect();
            let mut fc_row0 = crate::value::parse(&fc_lines[0], crate::MAX_ROW).unwrap();
            let fc_row1 = crate::value::parse(&fc_lines[1], crate::MAX_ROW).unwrap();
            fc_row0.set("room_event", fc_row1["room_event"].clone());
            let mut fc_encoded0 = crate::value::encode(&fc_row0, false, false).unwrap();
            fc_encoded0.push(b'\n');
            fc_lines[0] = fc_encoded0;
            let raw_fc: Vec<u8> = fc_lines.into_iter().flatten().collect();
            std::fs::write(&fc_path, raw_fc).unwrap();

            let fc_reader = Room::open(
                &first_created_dir,
                Session::default(),
                &Fixture,
                &stop,
                false,
                false,
            )
            .unwrap();
            assert!(fc_reader.discover_with_byte_limit(15_000).unwrap().1);
        });
        std::fs::remove_dir_all(&root).unwrap();
        result.unwrap();
    }

    #[test]
    fn selection_prefilter_preserves_escaped_and_invalid_consumers() {
        struct Fixture;
        impl Services for Fixture {
            fn canonical_provider(&self, value: &str) -> Result<String> {
                Ok(value.to_owned())
            }
            fn state_repository(&self, path: &Path) -> Result<PathBuf> {
                Ok(path.to_owned())
            }
        }
        let root = std::env::temp_dir().join(format!("oms-selection-filter-{}", unique().unwrap()));
        std::fs::create_dir(&root).unwrap();
        let stop = AtomicBool::new(false);
        let room = Room::open(&root, Session::default(), &Fixture, &stop, true, false).unwrap();
        for id in ["candidate", "other"] {
            room.create(Some(id), "Room", None, Some("owner"), None)
                .unwrap();
            let mut join = Join::new("owner", "codex");
            join.native_session = Some(
                if id == "candidate" {
                    "consumer-session"
                } else {
                    "other-session"
                }
                .into(),
            );
            room.join(id, join).unwrap();
        }
        let consumer = &digest(b"consumer-session")[..32];
        let path = root.join(".oms/threads/other.jsonl");
        let original = std::fs::read_to_string(&path).unwrap();
        let other = &digest(b"other-session")[..32];
        let escaped: String = consumer.bytes().map(|b| format!("\\u{b:04x}")).collect();
        let replaced = original.replace(other, &escaped);
        assert_ne!(replaced, original);
        std::fs::write(&path, replaced).unwrap();
        assert_eq!(
            room.selected(Some(consumer), None, None).unwrap().0,
            Selection::Ambiguous
        );
        std::fs::write(&path, format!("{}\n{{broken}}\n", original)).unwrap();
        assert_eq!(
            room.selected(Some("not-hex"), None, None).unwrap().0,
            Selection::Ambiguous
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn selection_streams_unrelated_rooms_and_detects_boundary_matches() {
        struct Fixture;
        impl Services for Fixture {
            fn canonical_provider(&self, value: &str) -> Result<String> {
                Ok(value.to_owned())
            }
            fn state_repository(&self, path: &Path) -> Result<PathBuf> {
                Ok(path.to_owned())
            }
        }
        let root = std::env::temp_dir().join(format!("oms-selection-stream-{}", unique().unwrap()));
        std::fs::create_dir(&root).unwrap();
        let stop = AtomicBool::new(false);
        let room = Room::open(&root, Session::default(), &Fixture, &stop, true, false).unwrap();
        for id in ["candidate", "other-a", "other-b", "other-c"] {
            room.create(Some(id), "Room", None, Some("owner"), None)
                .unwrap();
            let mut join = Join::new("owner", "codex");
            join.native_session = Some(
                if id == "candidate" {
                    "consumer-session"
                } else {
                    "other-session"
                }
                .into(),
            );
            room.join(id, join).unwrap();
            if id != "candidate" {
                use std::io::Write;
                let mut file = std::fs::OpenOptions::new()
                    .append(true)
                    .open(root.join(format!(".oms/threads/{id}.jsonl")))
                    .unwrap();
                for _ in 0..100 {
                    writeln!(
                        file,
                        "{{\"thread\":\"{id}\",\"seq\":100,\"text\":\"{}\"}}",
                        "x".repeat(1000)
                    )
                    .unwrap();
                }
            }
        }
        let consumer = &digest(b"consumer-session")[..32];
        assert_eq!(
            room.selected_with_byte_limit(consumer, 80_000).unwrap().0,
            Selection::Bound {
                room: "candidate".into(),
                participant: "owner".into()
            }
        );
        let path = root.join(".oms/threads/other-a.jsonl");
        let original = std::fs::read_to_string(&path).unwrap();
        let other = &digest(b"other-session")[..32];
        let joined = original.replace(other, consumer);
        let index = joined.find(consumer).unwrap();
        let line_start = joined[..index].rfind('\n').unwrap() + 1;
        let padding_row = "{\"thread\":\"other-a\",\"seq\":100}";
        let padding = 65536 - 16 - index - padding_row.len() - 1;
        let boundary = format!(
            "{}{}{}\n{}",
            &joined[..line_start],
            padding_row,
            " ".repeat(padding),
            &joined[line_start..]
        );
        assert_eq!(boundary.find(consumer).unwrap(), 65536 - 16);
        std::fs::write(path, boundary).unwrap();
        room.snapshots.borrow_mut().clear();
        assert_eq!(
            room.selected_with_byte_limit(consumer, 500_000).unwrap().0,
            Selection::Ambiguous
        );
        assert!(room.snapshots.borrow().contains_key("other-a"));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn selection_prefilter_skips_unrelated_malformed_room() {
        struct Fixture;
        impl Services for Fixture {
            fn canonical_provider(&self, value: &str) -> Result<String> {
                Ok(value.to_owned())
            }
            fn state_repository(&self, path: &Path) -> Result<PathBuf> {
                Ok(path.to_owned())
            }
        }
        let root = std::env::temp_dir().join(format!("oms-selection-filter-{}", unique().unwrap()));
        std::fs::create_dir(&root).unwrap();
        let stop = AtomicBool::new(false);
        let room = Room::open(&root, Session::default(), &Fixture, &stop, true, false).unwrap();
        for id in ["candidate", "other"] {
            room.create(Some(id), "Room", None, Some("owner"), None)
                .unwrap();
        }
        let mut join = Join::new("owner", "codex");
        join.native_session = Some("consumer-session".into());
        room.join("candidate", join).unwrap();
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(root.join(".oms/threads/other.jsonl"))
            .unwrap();
        writeln!(
            file,
            "{}\n{{broken é \\ud800}}\n{}",
            " ".repeat(20_000),
            " ".repeat(20_000)
        )
        .unwrap();
        drop(file);
        let consumer = &digest(b"consumer-session")[..32];
        assert_eq!(
            room.selected(Some(consumer), None, None).unwrap().0,
            Selection::Bound {
                room: "candidate".into(),
                participant: "owner".into()
            }
        );
        let path = root.join(".oms/threads/other.jsonl");
        let original = std::fs::read(&path).unwrap();
        std::fs::write(&path, [original.as_slice(), b"{torn"].concat()).unwrap();
        assert_eq!(
            room.selected(Some(consumer), None, None).unwrap().0,
            Selection::Ambiguous
        );

        room.create(
            Some("successor"),
            "Successor",
            None,
            Some("owner"),
            Some("missing"),
        )
        .unwrap();
        std::fs::write(&path, original).unwrap();
        assert_eq!(
            room.selected(Some(consumer), None, None).unwrap().0,
            Selection::Bound {
                room: "candidate".into(),
                participant: "owner".into()
            }
        );
        let successor_path = root.join(".oms/threads/successor.jsonl");
        let successor = std::fs::read(&successor_path).unwrap();
        let candidate = std::fs::read_to_string(root.join(".oms/threads/candidate.jsonl")).unwrap();
        let join_row = candidate
            .lines()
            .last()
            .unwrap()
            .replace("candidate", "successor");
        let joined = format!("{}{join_row}\n", std::str::from_utf8(&successor).unwrap());
        let escaped: String = consumer.bytes().map(|b| format!("\\u{b:04x}")).collect();
        let escaped_join = joined.replace(consumer, &escaped);
        assert_ne!(escaped_join, joined);
        std::fs::write(&successor_path, escaped_join).unwrap();
        room.snapshots.borrow_mut().clear();
        assert_eq!(
            room.selected(Some(consumer), None, None).unwrap().0,
            Selection::Ambiguous
        );
        assert!(room.snapshots.borrow().contains_key("successor"));

        let mut malformed = successor.clone();
        malformed.extend_from_slice(b"{broken}\n");
        malformed.extend_from_slice(&joined.as_bytes()[successor.len()..]);
        std::fs::write(&successor_path, malformed).unwrap();
        assert_eq!(
            room.selected(Some(consumer), None, None).unwrap().0,
            Selection::Ambiguous
        );

        std::fs::write(&successor_path, [successor.as_slice(), b"{torn"].concat()).unwrap();
        assert_eq!(
            room.selected(Some(consumer), None, None).unwrap().0,
            Selection::Ambiguous
        );

        std::fs::write(&successor_path, &successor).unwrap();
        let candidate = candidate.as_bytes();
        let other = std::fs::read(&path).unwrap();
        let scan_cost = |raw: &[u8]| {
            raw.split_inclusive(|b| *b == b'\n')
                .take(2)
                .map(<[u8]>::len)
                .sum::<usize>()
                + raw.len().min(TAIL_BYTES)
                + raw.len()
        };
        let limit = scan_cost(candidate) + scan_cost(&other) - other.len() + scan_cost(&successor)
            - successor.len();
        assert_eq!(
            room.selected_with_byte_limit(consumer, limit).unwrap().0,
            Selection::Ambiguous
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn historical_review_events_still_project() {
        let digest = "a".repeat(64);
        let (claim, failed, reviewer) = crate::model::review_ids("call-a", &digest, 1);
        let created = obj([
            ("thread", "room-a".into()),
            ("text", "Room".into()),
            ("room_event", obj([("kind", "created".into())])),
        ]);
        let event = |kind: &str, id: &str| {
            obj([
                ("kind", kind.into()),
                ("event_id", id.into()),
                ("task_id", "task-a".into()),
                ("call_id", "call-a".into()),
                ("patch_sha256", digest.clone().into()),
                ("review_call_id", reviewer.clone().into()),
                ("attempt", 1u64.into()),
            ])
        };
        let rows = vec![
            created,
            obj([("room_event", event("review-dispatch", &claim))]),
            obj([("room_event", event("review-dispatch-failed", &failed))]),
        ];
        assert!(crate::model::project(&rows).is_ok());
        assert_eq!(crate::model::structured_of(&rows).unwrap().len(), 2);
    }

    #[test]
    fn resumed_and_stored_resume_bindings_project() {
        let row = |seq: u64, e: Value| obj([("seq", seq.into()), ("room_event", e)]);
        let join = |who: &str| {
            obj([
                ("kind", "join".into()),
                ("participant", who.into()),
                ("provider", "codex".into()),
                ("role", "main".into()),
                ("label", who.into()),
                ("consumer", "c".repeat(32).into()),
            ])
        };
        let created = row(1, obj([("kind", "created".into())]));
        // A stored `main-resume` still moves membership and ownership.
        let mut moved = join("next");
        moved.set("kind", "main-resume");
        moved.set("replaces", "main");
        let state = project(&[created.clone(), row(2, join("main")), row(3, moved)]).unwrap();
        assert!(member(&state, "main").is_err());
        assert!(member(&state, "next").is_ok());
        assert_eq!(state.text("owner"), "next");
        // A swap after a resume clears the resumed attempt with the binding.
        let resumed = obj([
            ("kind", "bind".into()),
            ("participant", "main".into()),
            ("consumer", "d".repeat(32).into()),
            ("previous", "c".repeat(32).into()),
            ("attempt", "attempt-2".into()),
            ("replaces", "main".into()),
        ]);
        let swap = obj([
            ("kind", "main-swap".into()),
            ("participant", "main".into()),
            ("provider", "claude".into()),
            ("model", "model-a".into()),
            ("attempt", "attempt-3".into()),
            ("harness", "claude".into()),
        ]);
        let rows = [created, row(2, join("main")), row(3, resumed)];
        let p = project(&rows).unwrap();
        let p = member(&p, "main").unwrap();
        assert_eq!(p.text("attempt"), "attempt-2");
        assert_eq!(p["seq"], p["initial_seq"]);
        let swapped = project(&[&rows[..], &[row(4, swap)]].concat()).unwrap();
        assert!(member(&swapped, "main").unwrap()["attempt"].is_null());
    }
    #[test]
    fn claude_intent_binds_its_captured_receiver() {
        let path = std::env::temp_dir().join(format!("oms-room-intent-{}", unique().unwrap()));
        std::fs::create_dir(&path).unwrap();
        let result = std::panic::catch_unwind(|| {
            struct Fixture;
            impl Services for Fixture {
                fn canonical_provider(&self, value: &str) -> Result<String> {
                    Ok(value.to_owned())
                }
                fn state_repository(&self, path: &Path) -> Result<PathBuf> {
                    Ok(path.to_owned())
                }
            }
            let stop = AtomicBool::new(false);
            let room = Room::open(&path, Session::default(), &Fixture, &stop, true, false).unwrap();
            room.create(Some("intent"), "Intent", None, None, None)
                .unwrap();
            let mut join = Join::new("lead", "claude");
            join.native_session = Some("session-a".into());
            let captured = room
                .join("intent", join)
                .unwrap()
                .text("consumer")
                .to_owned();
            let mut intent = obj([
                ("kind", "publication".into()),
                ("id", "publish-intent".into()),
                ("digest", "a".repeat(64).into()),
                ("status", "pending".into()),
                ("delivery_unknown", true.into()),
                ("retry", false.into()),
                ("target", "claude.lead".into()),
            ]);
            let other = "0".repeat(32);
            let intend = |carry| room.append_at("intent", &intent, "App delivery intent", carry);
            assert!(intend(Carry::No).is_err(), "unbound intent accepted");
            assert!(intend(Carry::Receiver(&other)).is_err());
            assert!(intend(Carry::Receiver(&captured)).unwrap());
            intent.set("status", "persisted");
            intent.set("delivery_unknown", false);
            assert!(
                room.append_at("intent", &intent, "App delivery: persisted", Carry::No)
                    .unwrap(),
                "a receipt must settle its intent without the receiver"
            );
        });
        std::fs::remove_dir_all(path).unwrap();
        result.unwrap();
    }
    #[test]
    fn append_batch_stages_validation_and_preserves_prior_bytes() {
        let path = std::env::temp_dir().join(format!("oms-room-batch-{}", unique().unwrap()));
        std::fs::create_dir(&path).unwrap();
        let result = std::panic::catch_unwind(|| {
            struct Fixture;
            impl Services for Fixture {
                fn canonical_provider(&self, value: &str) -> Result<String> {
                    Ok(value.to_owned())
                }
                fn state_repository(&self, path: &Path) -> Result<PathBuf> {
                    Ok(path.to_owned())
                }
            }
            let stop = AtomicBool::new(false);
            let room = Room::open(&path, Session::default(), &Fixture, &stop, true, false).unwrap();
            room.create(Some("batch"), "Batch", None, Some("owner"), None)
                .unwrap();
            let valid = obj([("kind", "closed".into()), ("participant", "owner".into())]);
            let invalid = obj([("kind", "unknown".into())]);
            let before = std::fs::read(path.join(".oms/threads/batch.jsonl")).unwrap();
            assert!(
                room.append_batch_at(
                    "batch",
                    &[
                        (&valid, "Close", Carry::No),
                        (&invalid, "Invalid", Carry::No)
                    ]
                )
                .is_err()
            );
            assert_eq!(
                std::fs::read(path.join(".oms/threads/batch.jsonl")).unwrap(),
                before
            );
            let refused = ["pass", "word", "=", "abcdefghijklmnop"].concat();
            assert!(
                room.append_batch_at("batch", &[(&valid, &refused, Carry::No)])
                    .is_err()
            );
            assert_eq!(
                std::fs::read(path.join(".oms/threads/batch.jsonl")).unwrap(),
                before
            );
            assert!(room.append_batch_at("batch", &[]).unwrap().is_empty());
            assert!(
                room.append_batch_at("batch", &[(&valid, "", Carry::No)])
                    .is_err()
            );
            assert_eq!(
                room.append_batch_at("batch", &[(&valid, "Close", Carry::No)])
                    .unwrap(),
                vec![true]
            );
            let after = std::fs::read(path.join(".oms/threads/batch.jsonl")).unwrap();
            assert!(after.starts_with(&before));
            assert_eq!(
                room.append_batch_at("batch", &[(&valid, "Close", Carry::No)])
                    .unwrap(),
                vec![false]
            );
            assert_eq!(
                std::fs::read(path.join(".oms/threads/batch.jsonl")).unwrap(),
                after
            );
        });
        std::fs::remove_dir_all(path).unwrap();
        result.unwrap();
    }

    #[test]
    fn discover_reuses_single_descriptor_and_preserves_contracts() {
        use std::io::Write;
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt, symlink};

        let write_private = |path: &Path, body: &[u8]| {
            let mut file = std::fs::OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(true)
                .mode(0o600)
                .open(path)
                .unwrap();
            file.write_all(body).unwrap();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
        };

        struct Fixture;
        impl Services for Fixture {
            fn canonical_provider(&self, value: &str) -> Result<String> {
                Ok(value.to_owned())
            }
            fn state_repository(&self, path: &Path) -> Result<PathBuf> {
                Ok(path.to_owned())
            }
        }

        let root = std::env::temp_dir().join(format!("oms-room-discover-{}", unique().unwrap()));
        std::fs::create_dir(&root).unwrap();
        let result = std::panic::catch_unwind(|| {
            let stop = AtomicBool::new(false);

            // 1. Healthy mixed inventory: 3 active Rooms, 1 sealed Room, 2 non-Room threads.
            let healthy = root.join("healthy");
            std::fs::create_dir(&healthy).unwrap();
            let writer =
                Room::open(&healthy, Session::default(), &Fixture, &stop, true, false).unwrap();
            for id in ["room-a", "room-b", "room-c"] {
                writer
                    .create(Some(id), &format!("Title {id}"), None, Some("owner"), None)
                    .unwrap();
                let mut join = Join::new("owner", "codex");
                join.role = "main".into();
                writer.join(id, join).unwrap();
                let mut worker = Join::new("helper", "codex");
                worker.role = "worker".into();
                writer.join(id, worker).unwrap();
            }
            writer
                .send("room-a", Send::note("owner", "helper", "hello"))
                .unwrap();

            writer
                .create(Some("room-sealed"), "Sealed", None, Some("owner"), None)
                .unwrap();
            let sealed_path = healthy.join(".oms/threads/room-sealed.jsonl");
            let mut sealed_bytes = std::fs::read(&sealed_path).unwrap();
            sealed_bytes.extend_from_slice(
                b"{\"schema\":1,\"ts\":\"2026-11-27T00:00:00Z\",\"thread\":\"room-sealed\",\"seq\":3,\"role\":\"note\",\"agent\":\"agent\",\"text\":\"Rolled over\",\"room_event\":{\"kind\":\"successor\",\"target\":\"room-a\"}}\n",
            );
            std::fs::write(&sealed_path, sealed_bytes).unwrap();

            write_private(
                &healthy.join(".oms/threads/thread-one.jsonl"),
                b"{\"schema\":1,\"thread\":\"thread-one\",\"seq\":1,\"role\":\"topic\",\"text\":\"Plain\"}\n",
            );
            write_private(
                &healthy.join(".oms/threads/thread-two.jsonl"),
                b"{\"schema\":1,\"thread\":\"thread-two\",\"seq\":1,\"role\":\"topic\",\"text\":\"Plain 2\"}\n\
                  {\"schema\":1,\"thread\":\"thread-two\",\"seq\":2,\"role\":\"note\",\"text\":\"No event\"}\n\
                  {\"schema\":1,\"thread\":\"thread-two\",\"seq\":3,\"role\":\"note\",\"room_event\":{\"kind\":\"successor\",\"target\":\"room-a\"}}\n",
            );

            let reader =
                Room::open(&healthy, Session::default(), &Fixture, &stop, false, false).unwrap();
            crate::storage::reset_test_io_counters();
            let first = reader.list().unwrap();
            assert_eq!(crate::storage::test_open_count(), 6);
            assert_eq!(crate::storage::test_tail_read_count(), 4);
            assert!(!first.flag("incomplete"));
            assert_eq!(first.list("rooms").len(), 4);

            // Request-scoped reusable_snapshot hits only active cached Rooms with 0 I/O.
            crate::storage::reset_test_io_counters();
            for id in ["room-a", "room-b", "room-c"] {
                let snap = reader.reusable_snapshot(id).unwrap();
                assert_eq!(
                    snap.bytes,
                    std::fs::read(healthy.join(format!(".oms/threads/{id}.jsonl"))).unwrap()
                );
            }
            for skipped in [
                "room-sealed",
                "thread-one",
                "thread-two",
                "missing",
                "../bad",
            ] {
                assert!(reader.reusable_snapshot(skipped).is_none(), "{skipped}");
            }
            assert_eq!(crate::storage::test_open_count(), 0);
            assert_eq!(crate::storage::test_tail_read_count(), 0);
            assert_eq!(crate::storage::test_read_bytes(), 0);

            // Second list on the same Room reuses cached active snapshots with 0 opens.
            crate::storage::reset_test_io_counters();
            let second = reader.list().unwrap();
            assert_eq!(crate::storage::test_open_count(), 3);
            assert_eq!(crate::storage::test_tail_read_count(), 1);
            assert_eq!(second, first);

            // Mutate room-a via separate writer and atomically replace room-b.
            writer
                .send("room-a", Send::note("helper", "owner", "reply"))
                .unwrap();
            let room_b_path = healthy.join(".oms/threads/room-b.jsonl");
            let mut room_b_bytes = std::fs::read(&room_b_path).unwrap();
            room_b_bytes.extend_from_slice(
                b"{\"schema\":1,\"ts\":\"2026-11-27T00:00:00Z\",\"thread\":\"room-b\",\"seq\":5,\"role\":\"note\",\"agent\":\"agent\",\"text\":\"replaced\",\"room_event\":{\"kind\":\"message\",\"id\":\"msg-rep-1\",\"sender\":\"owner\",\"recipient\":\"helper\",\"message_kind\":\"note\"}}\n",
            );
            let tmp_b = healthy.join(".oms/threads/.tmp-room-b");
            write_private(&tmp_b, &room_b_bytes);
            std::fs::rename(&tmp_b, &room_b_path).unwrap();

            crate::storage::reset_test_io_counters();
            assert!(reader.reusable_snapshot("room-a").is_none());
            assert!(reader.reusable_snapshot("room-b").is_none());
            assert!(reader.reusable_snapshot("room-c").is_some());
            assert_eq!(crate::storage::test_open_count(), 0);
            assert_eq!(crate::storage::test_tail_read_count(), 0);
            assert_eq!(crate::storage::test_read_bytes(), 0);

            crate::storage::reset_test_io_counters();
            let third = reader.list().unwrap();
            assert_eq!(crate::storage::test_open_count(), 5);
            assert_eq!(crate::storage::test_tail_read_count(), 3);
            let msg_count = |list: &Value, target: &str| {
                list.list("rooms")
                    .iter()
                    .find(|r| r.text("id") == target)
                    .unwrap()
                    .number("message_count")
            };
            assert_eq!(msg_count(&third, "room-a"), 2);
            assert_eq!(msg_count(&third, "room-b"), 1);

            // Hardlink or permission widening invalidates reusable_snapshot immediately with 0 opens.
            let hard_c = healthy.join(".oms/threads/hard-c.jsonl");
            std::fs::hard_link(healthy.join(".oms/threads/room-c.jsonl"), &hard_c).unwrap();
            crate::storage::reset_test_io_counters();
            assert!(reader.reusable_snapshot("room-c").is_none());
            std::fs::remove_file(&hard_c).unwrap();
            assert!(reader.reusable_snapshot("room-c").is_none());

            let room_a_path = healthy.join(".oms/threads/room-a.jsonl");
            std::fs::set_permissions(&room_a_path, std::fs::Permissions::from_mode(0o620)).unwrap();
            assert!(reader.reusable_snapshot("room-a").is_none());
            std::fs::set_permissions(&room_a_path, std::fs::Permissions::from_mode(0o600)).unwrap();
            assert!(reader.reusable_snapshot("room-a").is_none());
            assert_eq!(crate::storage::test_open_count(), 0);
            assert_eq!(crate::storage::test_read_bytes(), 0);

            // 2. Malformed, oversize, symlink, and hardlink entries fail safely and signal incomplete.
            let bad = root.join("bad");
            std::fs::create_dir(&bad).unwrap();
            let bad_writer =
                Room::open(&bad, Session::default(), &Fixture, &stop, true, false).unwrap();
            bad_writer
                .create(Some("good-room"), "Good", None, Some("owner"), None)
                .unwrap();
            let threads = bad.join(".oms/threads");
            symlink(
                threads.join("good-room.jsonl"),
                threads.join("sym-room.jsonl"),
            )
            .unwrap();
            let plain = threads.join("plain.txt");
            write_private(&plain, b"plain\n");
            std::fs::hard_link(&plain, threads.join("hard-room.jsonl")).unwrap();
            write_private(&threads.join("bad-head.jsonl"), b"{bad\n");
            let mut bad_body =
                String::from_utf8(std::fs::read(threads.join("good-room.jsonl")).unwrap())
                    .unwrap()
                    .replace("good-room", "bad-body")
                    .into_bytes();
            bad_body.extend_from_slice(b"{bad\n");
            write_private(&threads.join("bad-body.jsonl"), &bad_body);
            let huge = threads.join("huge-room.jsonl");
            write_private(&huge, b"");
            std::fs::OpenOptions::new()
                .write(true)
                .open(&huge)
                .unwrap()
                .set_len(crate::MAX_FILE as u64 + 1)
                .unwrap();

            let bad_reader =
                Room::open(&bad, Session::default(), &Fixture, &stop, false, false).unwrap();
            crate::storage::reset_test_io_counters();
            let (found, incomplete) = bad_reader.discover().unwrap();
            assert!(incomplete);
            assert_eq!(found.len(), 1);
            assert_eq!(found[0].text("id"), "good-room");
            assert_eq!(crate::storage::test_open_count(), 3);
            assert_eq!(crate::storage::test_tail_read_count(), 2);

            crate::storage::reset_test_io_counters();
            assert!(bad_reader.reusable_snapshot("good-room").is_some());
            for skipped in ["sym-room", "hard-room", "bad-head", "bad-body", "huge-room"] {
                assert!(bad_reader.reusable_snapshot(skipped).is_none(), "{skipped}");
            }
            assert_eq!(crate::storage::test_open_count(), 0);
            assert_eq!(crate::storage::test_tail_read_count(), 0);
            assert_eq!(crate::storage::test_read_bytes(), 0);

            // 3. Budget boundaries and large sealed fallback.
            let budget_dir = root.join("budget");
            std::fs::create_dir(&budget_dir).unwrap();
            let budget_writer = Room::open(
                &budget_dir,
                Session::default(),
                &Fixture,
                &stop,
                true,
                false,
            )
            .unwrap();
            budget_writer
                .create(Some("exact-room"), "Exact", None, Some("owner"), None)
                .unwrap();
            let exact_path = budget_dir.join(".oms/threads/exact-room.jsonl");
            let mut ws = vec![b' '; 32 * 1024];
            *ws.last_mut().unwrap() = b'\n';
            let mut exact_bytes = std::fs::read(&exact_path).unwrap();
            let header_len = exact_bytes.len();
            exact_bytes.extend_from_slice(&ws);
            std::fs::write(&exact_path, &exact_bytes).unwrap();
            let exact_len = exact_bytes.len();

            let budget_reader = Room::open(
                &budget_dir,
                Session::default(),
                &Fixture,
                &stop,
                false,
                false,
            )
            .unwrap();
            crate::storage::reset_test_io_counters();
            let (exact_fit, incomplete) =
                budget_reader.discover_with_byte_limit(exact_len).unwrap();
            assert!(!incomplete);
            assert_eq!(exact_fit.len(), 1);
            assert_eq!(crate::storage::test_open_count(), 1);

            let cold_reader = Room::open(
                &budget_dir,
                Session::default(),
                &Fixture,
                &stop,
                false,
                false,
            )
            .unwrap();
            crate::storage::reset_test_io_counters();
            let (short_fit, incomplete) =
                cold_reader.discover_with_byte_limit(exact_len - 1).unwrap();
            assert!(incomplete);
            assert!(short_fit.is_empty());
            assert_eq!(crate::storage::test_open_count(), 1);

            crate::storage::reset_test_io_counters();
            let (zero_fit, incomplete) = cold_reader.discover_with_byte_limit(0).unwrap();
            assert!(incomplete);
            assert!(zero_fit.is_empty());
            assert_eq!(crate::storage::test_open_count(), 0);

            budget_writer
                .join("exact-room", Join::new("owner", "codex"))
                .unwrap();
            let grown_len = std::fs::metadata(&exact_path).unwrap().len() as usize;
            crate::storage::reset_test_io_counters();
            let (short_growth, incomplete) = budget_reader
                .discover_with_byte_limit(grown_len - 1)
                .unwrap();
            assert!(incomplete);
            assert!(short_growth.is_empty());
            assert_eq!(crate::storage::test_read_bytes(), header_len + TAIL_BYTES);

            crate::storage::reset_test_io_counters();
            let (grown, incomplete) = budget_reader.discover_with_byte_limit(grown_len).unwrap();
            assert!(!incomplete);
            assert_eq!(grown.len(), 1);
            assert!(!grown[0].list("participants").is_empty());
            assert_eq!(crate::storage::test_open_count(), 1);
            assert_eq!(
                crate::storage::test_read_bytes(),
                header_len + TAIL_BYTES + 512 + grown_len - exact_len
            );

            // Sealed Room whose padded body exceeds byte_limit still resolves as sealed in 1 open.
            budget_writer
                .create(Some("sealed-big"), "Big Sealed", None, Some("owner"), None)
                .unwrap();
            let sealed_big_path = budget_dir.join(".oms/threads/sealed-big.jsonl");
            let mut padded = std::fs::read(&sealed_big_path).unwrap();
            for _ in 0..8 {
                padded.extend_from_slice(&ws);
            }
            padded.extend_from_slice(
                b"{\"schema\":1,\"ts\":\"2026-11-27T00:00:00Z\",\"thread\":\"sealed-big\",\"seq\":3,\"role\":\"note\",\"agent\":\"agent\",\"text\":\"Rolled over\",\"room_event\":{\"kind\":\"successor\",\"target\":\"exact-room\"}}\n",
            );
            std::fs::write(&sealed_big_path, padded).unwrap();

            let final_reader = Room::open(
                &budget_dir,
                Session::default(),
                &Fixture,
                &stop,
                false,
                false,
            )
            .unwrap();
            crate::storage::reset_test_io_counters();
            let (both, incomplete) = final_reader
                .discover_with_byte_limit(exact_len + 16384)
                .unwrap();
            assert!(!incomplete);
            assert_eq!(both.len(), 2);
            assert_eq!(crate::storage::test_open_count(), 2);
            assert!(
                both.iter()
                    .find(|r| r.text("id") == "sealed-big")
                    .unwrap()
                    .flag("sealed")
            );
        });
        std::fs::remove_dir_all(root).unwrap();
        result.unwrap();
    }
}

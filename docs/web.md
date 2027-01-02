# In a browser

`oms web` shows the projects, open conversations with Pi, agents, patches, machines and usage of
this computer in your browser, also on your phone. It only reads, unless you start it with `--control`: then a login
that you gave for it can also [act](#letting-it-act). It asks a model only when you press for it,
under [Today](#today).

## Install and run

It is not part of a usual build:

```bash
scripts/install.sh --pi --web   # an update keeps it; without it again: --uninstall, then install
oms web                         # runs until Ctrl-C and prints an address to log in with
oms web --open                  # opens it in the browser of this computer as well; on macOS type the code
oms web --port 8080             # instead of 7717
oms web --control               # logins given for it may act
oms web status                  # whether it runs, and where
oms web link                    # another address to log in with, which only reads
oms web link --control          # the same for a login that may act
oms web stop                    # agents and commands go on
```

One runs at a time. It reads the settings when it starts; after a change, or an update of
OMS, start it again. Only a question of [Today](#today) reads them anew. To keep it when you close the terminal, run it inside tmux.

**New session** uses `pi`, its Node runtime and `tmux` on the **server's** `PATH`, not
those of the browser or an interactive shell. A systemd user service may omit `~/.local/bin`.
For a transient service pass `--setenv="PATH=$HOME/.local/bin:/usr/local/bin:/usr/bin:/bin"`
to `systemd-run --user`, adding your trusted Pi and Node directories if installed elsewhere.
Check `pi --version`, `node --version` and `tmux -V` with that path before starting the service.
Do not add project directories or an empty path component.

## A task without a Pi turn

With a **terminal** grant, open a local project's **Direct task…**. Choose a CLI
login, optionally name a model as listed by `oms models`, and describe the whole
job. This is a one-shot worker, not a simulated chat or a new Pi session. It uses
that CLI's own subscription, not Pi's authentication. A listed login need not be
ready. **Preview** may check its login, models and limits but sends no task to a
model. Check the selected route, reported limiting window (if any), access and
text before **Start task**. No other account is substituted. An isolated patch
can include a check command; both the check and the worker run away from your
working tree. Review the result before applying. A successful exit alone is not
proof that the answer or patch is right.

A confirmation belongs to this browser login and project directory for two
minutes and works once. Admission is checked again. If the connection breaks,
look at the project's runs before submitting anything again. Restart the server
after changing settings. A server shutdown can interrupt unfinished work.

From a successful direct run use **Continue task…** for a short correction.
Use the same access. Reads stay on the same login and require a resumable
session. For patches you can change accounts explicitly: the next worker may
receive files, the earlier task and report, **not** the other provider's private
conversation. Re-enter the check when continuing a checked patch; one with acceptance
criteria keeps its first check, which the preview shows. Neither
running nor continuing applies the result. A failed run may have a partial
patch; inspect it rather than silently starting over.

### Claude Code, Codex and Antigravity as sessions

With terminal access, **＋** beside a project opens an OMS chat. Opening or restoring it does not
start a process. By default the official subscription CLI runs in a writable isolated copy. Review
its changes before applying them.

For **Claude Code**, choose **Work directly in project** before the first message and confirm
only for a trusted project. This grants the CLI shell and edit access as the web server user,
including Git, network access and installed dependencies. The **Direct** badge means changes
are immediate in the shared checkout, with no patch review or automatic rollback. Cancellation
cannot undo commands. After a reload the next send requires confirmation again. Start a new
chat to change scope. Delegated workers and existing isolated conversations remain isolated.
Subscription checks, CLI-managed restrictions and host network policies still apply.

Pi, Claude Code, Codex and Antigravity share the composer, message controls, Markdown and
activity summaries. A visible browser tab uses one event stream, even in split view. Changes
trigger a fresh read of the affected conversation; a reconnect also refreshes active runs.
These updates never resend a prompt. The chat shows reported activity, not a terminal screen. Use **Terminal** separately for interactive commands. `/model` and `/effort`
open the web picker. `/resume` lists chats with runs in this tab for the same project and CLI,
including closed chats. `/resume name` filters by name or chat reference. Choosing one reopens
its receipts without sending a message or attaching to a terminal. It does not search the CLI's
private history. `/continue` prepares an editable request to finish and verify the remaining
work; review it and press Send or Queue. Commands marked **CLI reference** are not sent.

During a run, Send queues a continuation on the same CLI. It starts only after success, not as an
interrupt. Claude Code and Codex resume the CLI session. Antigravity pins its shell to the
previous working directory, so each follow-up starts a fresh CLI conversation with bounded
prior requests and the last reply summary. With an empty composer, use **Stop** to request
cancellation and confirm it. While drafting, use the chat menu instead. Closing the pane
does not cancel anything.
The sidebar remembers chats in this tab, including the latest 24 receipts per chat, not a second
copy of their transcripts. Opening by name returns to the last chat for that project and app.
Use **New chat** for a separate conversation. Project runs remain available after closing a chat.

Up to six files or pictures go along as validated paths. Access depends on the CLI sandbox;
this is not a guarantee that the model can see an image.

With **＋ → Codex** and so on in a conversation of Pi, the app stands beside it, and the
sidebar shows both in one split group.
An app that was opened on its own joins the same way: drag its row onto a conversation of the
same project, including directly onto an open Pi pane. You can also drag a Pi row onto the app
or use **… → Open side by side**. The chat and its unsent draft move together. A split has one
pane for each program; another session of it takes the place of the one that is there.

The sidebar **…** menu shows the model and, while a CLI is running, its verified process ID.
It can change every turn. Pin and rename are local to this tab. Close keeps the reference under
**Closed chats** in the same app’s title menu. Delete removes the tab’s reference and draft, not
project runs or the provider’s history. CLI drafts are memory-only and do not survive reload.

**Project board** shares notes across Pi and these apps in the same web login. Refresh to see
updates. A target is a public label, not an inbox or notification. Notes are untrusted. They expire
after 30 minutes and do not survive a server restart. Up to 40 notes or 1 MiB per board; 256 KiB per note.
This is separate from the Pi folder feed.

The tab keeps up to 100 conversations. Receipts do not contain prompt text, output, login
secrets or confirmation tickets. Unsaved CLI drafts do not survive a page reload.
A lost confirmation is not replayed. Check the project's runs if the outcome is unclear.

## What Overview shows

First a panel of how much is left in each plan: a ring for each login with the window that has the
least left, and a line for each of its windows with the time until it resets. On a phone only the
rings show; tap one for its windows. A login says when it was read once that is over half an hour ago. These are saved observations, not a guarantee that a request will run. A
window that reset is unknown, not full. A reading without a reset expires after an hour. A login
that reports no usable limits is named without a fabricated balance.

Opening the page does not contact providers. `oms status` on the host asks the installed CLIs;
the page rereads saved data within a minute. The server uses the logins configured at startup.
Overview, Plans and **Usage** show the same saved allowances. Changing the reporting period
or grouping in Usage does not change those balances. **Recorded plan readings** lists the last
recorded percentage used for each window in the selected period. It is not a current balance:
unchanged readings can be omitted and a window may since have reset.

The bar under the plans shows how many recorded worker runs ended in the last seven days, grouped
by provider. This includes failures and cancellations. Its parts are not
shares of spend, tokens or plan limits. Open the bar for the full Usage table. The token totals
exclude the main Pi conversation. Cache reads are part of input, not added to it. “At least” is a
lower bound where reports are incomplete.

Under the panel stand the decisions, Today, the picture of what runs where, and the projects. The first
line also counts the conversations in which Pi asks you something or works; the questions
lead to the first of them. Beside
them stands how much of each computer is in use, and what is out of service there.

"What runs where" uses records already on the page. Read it from left to right: tools (Pi,
agent logins, commands and remote jobs), projects with their active sessions and work, then the
computer or cluster. The local computer is where Pi or the provider CLI runs, not necessarily
where a model runs. Claude Code, Codex and Antigravity web chats appear once per live run.
Select a row to return to a matching open chat in this tab, or to see the run if there is no match.
With terminal access, recognized non-idle apps in OMS terminals link to their own panes. The map
never scans other shells. A message’s status sits beside its time: Pi may read it after a step,
while a queued CLI follow-up waits for the preceding turn to succeed. Account waits are separate.
Lines distinguish running, queued, failed and uncertain work. For remote jobs,
**Last** and the time are from the last OMS record, not a live scheduler check or elapsed runtime.
An available machine does not imply that its jobs were checked recently. A group shows its oldest
record. Open it to see each record’s age and search by Slurm job number or OMS run ID. Missing and
stale sources are named separately. Keyboard focus follows a job as it joins or leaves a group.
If a control disappears, focus stays in the map, on the project or route selector where possible.
Hover or focus
a tool, project, row or machine to trace its connections. Choose **Trace routes** to highlight
one tool, project or machine, even on a phone. The picker includes work outside the visible map.
A count like **3/5** means three items are drawn and five are loaded. Individual endpoint
cards also show both counts when they differ, counting every member of a group. **Find all** searches all the loaded work for the
selected route without moving failed work out of view or changing the project order.
Select a machine or registered project name above the map to open its details, including on
phones where the machine card may be hidden. A removed machine leads to its jobs instead.
Machine cards still open details. A tool button also toggles highlighting. Reset the picker or
press Escape inside the map to release it. The selection clears when no matching work remains loaded. Expand one project in place to see up to eight rows and
their additional routes; its heading still opens the project. **Find N more** searches items beyond
those rows. The same control below the map searches work from projects and folders beyond the first
eight, including unregistered directories. These lists use only loaded records, not a new scan.
Select a grouped row to search the
individual conversations, workers, commands or jobs by name, model or ID. Conversation groups
preview two session names (PID if unnamed), never the last message. Search by PID to distinguish
sessions with the same name. The order is fixed when
opened. Escape returns to the map. A conversation that has restarted since the list opened cannot
be selected once the replacement appears in the current session list. Back restores the expanded
project and pinned tool for that visit and focuses the chosen route if it is still shown. This state
lives only in tab memory, not in the URL or browser history. On a phone each row names its tool
and place instead of drawing lines. Machines with problems stay visible above the rows. A job that failed stays for a day, until the project sends the next one there, or until you
mark it as seen in the inbox of this browser. Projects where something failed or waits for you
come first, the others and the places go by their names. At most 8 projects, 8 tools and 8 places are drawn,
and the others counted. Machines that are down or out of service are the last to be left out, and
are drawn also when nothing runs.

## Today

A press on "Today" asks one model once what to do next, over all projects. It proposes up to five
things in order: first what waits for a decision, then what is broken, then the next step of a
goal. An item opens the Pi conversation of its project with the proposed words in the box: of
several the one that asks you something, else one that is idle. Another item of that project takes
the place of words that you did not change. Where no Pi is open they wait on the page of the
project. Open Pi with them, copy them, or explicitly confirm deletion. When several sessions are
open there, **Choose session…** lets you search by name, model or ID. It marks existing drafts;
the text is appended, not sent. A changed session or a terminal answering for another project
cannot take the draft. You check and send the words: OMS sends and
starts nothing, and without a press asks nobody. If Pi closes before you send, you can recover
the text on the project page. With attachments this copies text only and keeps the original
and its attachments together. Recovered words are not replaceable suggestions. Finish uploads
and review any draft from an earlier Pi session before combining drafts.
Every login sees the last answer; to ask
needs one that may [act](#letting-it-act).

What the model gets is up to 24 KiB of short facts and no conversation: goals that are active or
paused with what is still open, results and questions that wait, failures of the last day by what
they were for, what is at work, whether an open Pi works, is idle or asks something, with the title
of that question, and the machines that are out of service. That is of up to 40 projects that were used
within 14 days or have something waiting, and that are at their place. Each gets the same share.
Keys that OMS recognizes are left out.

OMS chooses the model as for a `fast` read-only [`ask`](providers.md) that names none: one of your
subscriptions, which it uses a little of, or a model of your own. It never pays for it, whatever
the settings allow, and goes by them as they are at the press. **The facts of a project go to no provider that its
[`.oms.toml`](providers.md#settings) denies**, there or in a folder where one of the facts comes
from. Such a project is left out and named, as is one whose file cannot be read. A run that was
`local-only` is told without its words, unless `[routing] preference` in your settings is
`local-only`, so that this question stays here as well.

One question runs at a time, for up to 120 seconds, and three minutes with a wait for a place or a
second provider. `oms web stop` ends it. It is a run like others under `oms agents`, but belongs to
no project and is never in the inbox. If it fails, or its answer cannot be read, the page says why
and keeps the last good answer, also over a restart.

## Logging in

The printed address holds a code. It works once, for 10 minutes, and is worth nothing after
10 wrong tries or once there is a newer one. On this computer the browser then stays
logged in until `oms web` ends, and through Tailscale for 30 days, also over a restart. Typing
the code works too; small letters and spaces do not matter.

The server listens on 127.0.0.1 only. On Linux it also refuses connections of other
accounts of this computer. macOS does not tell whose a connection is, so there the login
alone keeps them out. Browsers send the cookie of `127.0.0.1` to every port of it: do not
open untrusted local servers under that name in the same browser.

Do not open the address of this computer while OMS does not serve it. Where there are other
accounts any of them can have the port then. The cookie that it gets opens nothing any more, but
what it serves can stay in your browser and read along once OMS is back. Each login with a code
clears what the browser kept for the address; an open page goes on until you reload it, also one
through which you logged in. If you did open it, log in with a new code and then reload the page.
The page you log in through puts back what you made in it: drafts, project notes, task boards,
saved conversations, templates, favourites and your settings.

A logout also removes from the browser what you wrote and did not send.

A login at `127.0.0.1` also empties the cache of the browser, of every site. A full one can hold the
login for a while. A login through Tailscale leaves the cache alone, as a phone would hold it too
long. The browser keeps the files that make up the page and asks at each visit whether they changed;
it keeps no answer of the API.

## Letting it act

`oms web --control` starts a server that can act, and the code it prints is for a login that
may. `oms web link --control` prints another; one of `oms web link` only reads. Both are
needed: a login that only reads stays so at such a server, and one that may act only reads at
a server without `--control`. On macOS only a login through Tailscale may act, and
`--control` asks for `--tailscale`: nothing there tells whose a connection to 127.0.0.1 is.

**Such a login is as strong as a shell of yours.** What it writes to a Pi session is a message of
yours: Pi's model does it, with the tools and rights that Pi has. Give one only to a browser that
you would give your terminal.

It can

- write to a conversation that is open in Pi, now or after the turn, and end the turn. The page
  says what became of each message. The text goes to Pi as you wrote it: commands (`/…`, `!…`)
  are refused, as are control and invisible characters. A message can take **256 KiB** of UTF-8
  (about 87,000 Hangul syllables), including any file references. It goes as one message, never
  split or shortened. This does not increase the model's context window. Older extensions take
  only 16 KiB: use `/reload` in the original Pi terminal when idle. Worker instructions still
  take at most 16 KiB.
- open Pi in a project that OMS knows, in its folder, in a session as `oms` makes one there. If one
  is open, it is named instead, unless you explicitly choose **New session**. No model is
  called just to open Pi. The session goes on when `oms web` ends and
  has the environment that `oms web` was started with, so start that in a terminal or in tmux and
  not as a service. If Pi asks something first, such as whether it may trust the folder, answer
  in its terminal: `oms --session NAME`. The CLI equivalent of **New session** is `oms --new`.
- ask a model what to do [today](#today), over all projects. This uses a little of a plan.
- instruct an agent at work that a conversation in Pi started, while that is open there.
- cancel an agent or a command of this computer, one run at a time. That is a request: the
  run ends when its owner has stopped it. If the process that owned it is gone, its worker is
  told to stop and the run stays orphaned until Pi or the CLI next look.
- stop a command or job of OMS on another machine, as `oms attach ID --stop` does. This
  connects to that machine, with your SSH. For a job it asks Slurm to cancel, and the page says
  so until the job has ended. When the connection breaks, Slurm does not answer or 150 seconds
  have passed, the run may have been stopped all the same: look with `oms attach ID`.
- accept or reject a result that nobody has decided on. A decision made meanwhile stands, by
  whom ever; to change one, use Pi.
- put a patch, or some of its files, into the checkout that the run was made for. It is the
  patch that was shown: another one is refused, and so is one that was accepted, rejected, or
  applied and taken out again meanwhile. A file that was renamed takes its old name along. Your
  edits stay, and where one is in the same place nothing is changed. A run whose check failed
  can be applied too, and stays one whose check failed. Nothing is committed, pushed or merged.
  To take a patch out again, ask Pi. In a multi-file diff, select a filename to jump to its
  changes. **↑ Files** in the sticky heading returns to that filename without altering any
  chosen files. Folding and expanding sections does not change the selection either.
  With eight or more loaded file sections, **Find file** searches those paths. Select a result
  to jump there. It never filters the checkboxes or changes which files would be applied.
- look at another machine now, as `oms machines NAME` does: one connection with your SSH that
  reads what the machine has and starts nothing. What it said within the last minute is not asked
  for again. One that is switched off, or whose `until` is over, is refused, as is a second look
  while one runs. After 120 seconds it is given up. A visible control page also checks
  [enabled machines every five minutes](#computers-in-use) without prompting.

A patch goes only where OMS knows the repository that it was made in: not into a clone at the
same path, also after you moved the original. A project that is new to OMS takes a few
seconds until then, and a new name or place a minute or two.

**Voice input** in a writable Pi conversation is optional. Choose its language, Korean
(default) or English, in **Settings**. Tap the microphone to listen at once. Your browser may send audio to its
speech recognition service; do not tap if that is unsuitable for the conversation. OMS does not
capture or store audio. The red microphone means listening. Tentative words appear directly in the
composer and are replaced as recognition improves. Editing a visible preview takes over the text and
stops recognition. Tap again to finish (automatic after one minute), review the draft, then press
**Send** yourself. Leaving or hiding the tab stops recognition. Confirmed phrases stay in the tab like
typed text, even on recognition failure; unconfirmed words are not saved automatically. This needs a secure
page (HTTPS or localhost). If the browser does not support it, try your keyboard's dictation instead.

The message box starts on one line and grows as you type. Drop files onto the box,
choose them with **+**, or paste pictures. Up to six attachments go with a message.
Scroll sideways through the attachment strip. **Back into the box** keeps the existing draft
and receipt separate until all attachments fit, including any uploads still in progress.
They upload to this host when added. Write what to do with them and press **Send** or
Enter to give them to Pi. Ctrl+Enter or Shift+Enter inserts a line break. Removing a chip takes it out of the draft, not off the host.

For a file other than a picture (up to 8 MiB), Pi gets the file name and a reference to the
private copy on this host, not the bytes in the prompt. It can use its tools to read the file.
In the conversation your message shows the name only.
Access and format support depend on the session. Do not attach secrets. Files have random
names in `web/attachments/`, not in your project. The last 64 are kept for up to a week;
cleanup runs at startup and on upload. There is no web download route for those copies.

For pictures, the browser draws each anew, at most 2,000 pixels a side, so the place where a phone took it does not go
along. Pi gives them to the model of the conversation; if that sees no pictures, or the Pi is older
than this, the message is refused and not sent without them. They are kept in `web/pictures/` for a
week, the last 200, as one that did not arrive may be sent again; older ones go when `oms web`
starts or the next one comes.

The page asks before each of these but a message, the end of a turn and [Today](#today), once, and sends it once. The buttons are on the page of the
run, or of the machine, those for a patch above the patch itself. Before the question for a patch
it looks at what would change, and says what speaks against it, such as a check that failed. If no answer comes it
says so and does not try again: the action may have been carried out.

A message goes only to the Pi process that has said, on the same connection, that the conversation
is open in it. If two that answer have it open,
neither gets it; one that does not answer is not counted. "Pi does not answer" means that nothing was
sent; "it is not known whether" that Pi had the message and did not say what it did with it.
Sending the same one again is safe, as Pi knows it by its id.

But for the question of [Today](#today) it starts no agent, and it retries none: ask for that in a conversation. The page of a run that failed,
here or on another machine, puts the words for it into the box of Pi, and you send them. For one
that ended there without a known result they ask what became of it first. An action goes on to its end when
the browser leaves, and what the run then shows is what happened. `oms web stop` waits up to
15 seconds for one, but not for another machine.

Every action but adding an attachment leaves two lines in `web/actions.jsonl` of the state directory, one before and one
after: when, which login (by a name that opens nothing), what, for which run, machine, project or
conversation, and what came of it, `unknown` where it may have been done. Of a message it has the id and the length,
never the text. A look at what a patch would do is not among them, though it counts for the limits. Where
the first cannot be written nothing is done. At 1 MiB it begins anew and the one before is kept
as `actions.old.jsonl`. Keys, wheel and size of a terminal are not logged, only that it was opened,
closed or pasted into.

## On your phone, with Tailscale

```bash
oms web --tailscale
```

This needs Tailscale with MagicDNS and HTTPS certificates. On Linux OMS starts `tailscale serve`
for it, of the Tailscale that [your settings](machines.md) name, and ends it with the server: no
`sudo`, and no setting stays behind. Your user must be allowed to serve: it is where your
tailscaled runs as you, or after `sudo tailscale set --operator=$USER` once. Otherwise OMS shows
what the client says, and the page is reached on this computer only.

OMS takes no port that serves something else. It uses the first free one of 443, 8443 and 10000;
`oms web --tailscale=8443` names one. The address ends in the port, unless that is 443.

The other way stays when OMS is off, and it needs root once, as Tailscale takes a socket only from
root. OMS prints this command where its client may not serve, and on macOS:

- `sudo tailscale serve --bg --https=443 unix:…/web/serve.sock` leads there. `oms web --tailscale`
  finds it, by whichever port, and starts nothing.
- `sudo tailscale serve --https=443 off` ends it. Until then Tailscale answers there with an error
  while OMS is off.

It is also the stronger one on a computer that others use. The client leads to a port of 127.0.0.1.
OMS and the client both hold that port, so no other program can take it while one of them lives, and
only your processes and root get an answer there. After an `oms web` that was killed the phone must
log in again.

A phone is paired with [pi-mobile](extensions.md) at one address, port included: OMS leaves that
one alone. Browsers send the cookie of one port to the others of the same name, so pi-mobile's
server, a program of your own, gets that of OMS too. Its page cannot act with it.

Then open the printed `https://` address on the phone, or the address without the code and
type the code. For another device, `oms web link` prints a new one. A login on the phone is
no login on this computer, and the other way round. The browser of a phone can put the page on
the home screen, where it opens without an address bar. Nothing of it is kept there: without a
connection it does not open. Being in your network is no login, nor
is the name that Tailscale adds to a request. Never use `tailscale funnel` for it: that
opens the login page to the internet.

## Conversations

The overview shows each project that has a session of Pi open on this computer, a run at work or a
decision for you, with the last thing that was said in it, its model and whether Pi works or asks; the
others stand below it by name. Right below its first line it names
the nodes of a cluster that are down and the partitions that are closed, as OMS last saw them.
With more than one machine affected it says how many, and leads to **Machines**.

The sidebar keeps **Overview**, **Inbox**, **Projects** and **Jobs**. Under **Projects**, toggle
**Active** to hide projects without an open chat, running work or a pending decision. The current
project stays visible. The count follows the filter; filtering does not change which folders are
folded. If nothing is active, all projects appear and you can still turn the filter off.
The target icon expands only the current project, and the paired arrows fold or expand all.
Repeated chat titles in a project show Pi process IDs. Split members also have pane numbers.
In a writable session list, **… → Pin session** keeps a chat near the top in this tab without
opening it. Pinning does not reorder split panes.
Inside the project list, **↑/↓** or **k/j** moves between visible links and disclosures. On a project,
**←/→** collapses or expands its sessions. Tab still reaches the actions next to each row.
In the top icons, open
**Clusters → Machines** or **Plans → Usage** for the full pages. On a phone in a conversation,
open **Computer** first. Quick switch and the **g m** and **g u** shortcuts still work.
On a phone, the name at the top left of a run, project or machine leads to the page above it.
Draw a sheet down by its head to close it. One with text that is not saved asks first.
On a desktop, use the button next to **OMS** to collapse the sidebar to icons or reopen it.
Drag its edge to resize it or double-click to reset. With the divider focused, the arrow keys,
Home and End change its width. Escape cancels a drag. This browser remembers the width and fold.

Press **Ctrl+K** or **⌘K** for **Quick switch**, also available in the sidebar and phone drawer.
On phones, use the search icon in the page header or **Quick switch** in the drawer.
A short screen puts the same filters in a dropdown. The list shows up to 40 matches; type more
to narrow it. A notice marks cached session status after a failed refresh. Reopen to update it.
Search open sessions by name, ID, model, project, status or recent words, or find a project or page. Use
↑/↓ and Enter to open a result, or Escape or the same shortcut to stay put. Korean text matches
across composed and decomposed spellings. An exact session ID comes first, then names ahead of
mentions in recent messages. The results stay still while you choose. If the latest session list
shows a replacement, duplicate or closed conversation, reopen the switcher to choose again.
Selecting an already open split pane switches focus in place. The list uses the current page's data;
it does not search full transcripts. Search for `draft` to find open sessions with unsent text
or attachments in this tab. The sidebar marks them **Draft**, without exposing the text.
**Recent** shows open sessions among the last 20 conversation IDs visited since this page loaded,
previous first. **Settings → Keys** or **?** shows keyboard shortcuts, including on a phone.
The guide puts worker messaging first on a run page: Ctrl/⌘+Enter sends to a worker, while
Enter alone adds a line. In a Pi conversation, Enter sends and Shift+Enter or Ctrl+Enter
adds a line. Outside input fields and IME composition, navigation also recognizes the
corresponding Korean keyboard positions when the browser reports a jamo.
With focus in the desktop project list, **j** moves down one row and **g j** opens **Jobs**.
Outside inputs, press **g b** to return to the last other open, unambiguous session,
including a different pane of the same split. In a split, **g** then **1** through **6** jumps to
the matching numbered chat, not the tool panel. Numbers follow the current order, not permanent
session IDs. Removing a chat renumbers its neighbours.
**Unread or asking** collects unread replies and Pi questions, not project decisions in the inbox.
**Active** includes working, busy and compacting
sessions. **Drafts**, **Pinned** and **Tools** narrow the list without sending anything. Search tools by
name or shortcut. Opening a tool can load its data; a search alone does not contact a model.
`/recap` opens the local catch-up view, `/stats` shows session activity, and `/diff` opens Git & PRs
with terminal access. Terminal keys stay with the shell.

Project pages keep pending decisions and live work in view. **Changes** and **Run history**
start collapsed; expand either to inspect its records. A count such as `50+` means older runs
are available. **Failures only** filters loaded runs, including timeouts and failed verification;
load older pages to include them. Search within loaded runs by ID, name, task, machine or status,
or within the latest changes by ID, label, linked run or listed file. Pasting an exact ID narrows
the list to that record. A change search shows all loaded matches without the extra fold after
five items. Changing the failure filter starts at the newest result. **/** focuses the search in an open list. Search does not fetch more pages. Back restores both searches and returns
to the original row, even if several changes link to the same run, when that row is still present.
After switching tabs in a run, **Esc** or the **Project** link in Facts also returns to that
project's filtered list. Back still steps through the run tabs. A return visit requests up to 200 runs. If the previous run is missing from that range, use
**Show older runs** to continue in the same search. The browser history
holds a visit key, not the work itself. Folding a list neither accepts changes nor starts a review.

The badge beside a project name counts OMS runs across that project: agents, local commands
and remote jobs that are starting, running or orphaned. It excludes queued or waiting work
and Pi sessions. A number can remain while the current conversation is idle.

Switch conversations under their projects in the sidebar, or tap **Projects and sessions**
at the top left on a phone. The sidebar reveals the current session when you switch chats or
reopen navigation, without moving the conversation. A project you collapsed stays collapsed;
its heading is highlighted instead. Background refreshes leave your scroll position alone.
Open a folded list for idle sessions or the project itself for all of them. **Other sessions**
collects open Pi sessions without a matching project in the list. Use **Find session** to
search beyond the first twelve. Opening one does not register a project. If two Pi processes have the same conversation
open, their process numbers distinguish them in the list, but neither link chooses a process.

A conversation can be opened and read: what was said, which tools ran and the
beginning of what they printed, the answer that is being written, and why one broke off. The
newest 50 entries come first. Scroll up for earlier messages and down for the next ones, even
after the 500-entry window moves. If you reverse direction before a page arrives, returning
far from that edge keeps the late page from displacing the opposite end of a full conversation.
On supporting browsers, pulling down at the top of a chat does not reload the site.
Opening a group of commands pauses following so you can read its output. When folded
commands make both ends fit on screen, scroll in the direction you want to load.
The page keeps your place as messages arrive. **Newest**
skips straight to the end. If the branch changed or the gap cannot be joined within four reads,
use that shortcut rather than mixing two histories. **Retry earlier messages** appears only on failure. Long messages you write start folded to a preview. **Show more** opens a scrollable
copy; **Show less** folds it again. This does not change what you send. Beyond the first
32 KiB, opening a message reads just that entry from the same open Pi, up to 256 KiB. If it
cannot be read, the preview stays. Thinking and system messages are not shown. Replies show
up to 32 KiB and a tool's output up to 4 KiB.

Outside a text field, `/` searches the focused conversation even if another session's agent
board is pinned. Inside the board it focuses the board search. Within a run's Output or a
long diff, `/` opens **Find in output** or **Find file** when available, including in a side panel.
Split chat search and conversation tools show the selected chat number. Focusing another
chat's remove button does not change the selection or redirect the panel.
**Find in conversation** (Ctrl/⌘+Shift+F or `/find`) searches the text of loaded messages,
newest first. On a phone, open it from the conversation title. Filter by **You**, **Pi** or
**Summary** and press Enter to jump to a message or open a summary. Escape returns to the draft.
Conversation, question and open-session searches match composed and decomposed Korean text.
Highlights use the original characters, without editing the message. A match inside folded code
opens the block and scrolls sideways if needed. When a query matches several messages, use **‹ / ›**
to step through that list in the same pane. **Back to reading** returns to where you started if
that position is still loaded. Close the counter to stay on the current result. The search includes only
the loaded preview of a shortened message, not tool output, attachments
or the entire session file. Scroll up for more history before searching. Browser Find still works.

**CTX** shows the percentage of the context window used. Select it or type `/context` for
Pi's token estimate, window size and remaining space. On a phone, tap the conversation title
for the same details. `CTX ?` means there is no reliable count,
for example just after compaction and before the next reply. Older extensions may not report it.

A turning arc means Pi is working, inward arrows mean context compression, and an hourglass
means busy. An open circle means idle; a diamond marks a question. The icons stay still when
your device requests reduced motion. While Pi compacts context, the session list and
conversation header show **compacting**. Hover over the header status to see whether you requested it or Pi reached a context threshold or overflowed.
Afterwards, open **Context compacted** in the conversation to read the summary. The context
menu also jumps to the last compaction in the loaded messages (not an ordinary branch summary).
It preserves the draft and does not search unloaded history. The token count
is the size of the context before compaction, not the number of tokens saved. Opening a long
compaction summary loads up to 256 KiB from the same Pi; closing it drops the extra text.

Each step that Pi takes between two things that were said is a line: what it is, on what, and how
it stands: a command, the path that is read or changed, any other tool with what it was called
with, a notice, and what the model thought. The running one stands there too, with its time and,
for a command, the last lines that it wrote. Only the latest step is shown by default. A live
thought or tool takes that same spot. Click the summary above it (for example, “Ran 3 commands,
read 2 files”) to see earlier steps and failures. Open details stay in place while you read.

What the model thought is what its provider gives Pi: a summary, all of it, or nothing. While Pi
thinks, the line follows the end of it. Keys are hidden as anywhere else, and of a long thought up
to 32 KiB are shown, 4 KiB while it goes on. Pi needs the OMS of this version: one that was open
before needs `/reload` once. The sidebar says under a session that works which step it is at. The steps of
a worker have the same words, whichever tool it is.

What Pi and workers write is drawn as Markdown, as is a `.md` file under [Files](#fetched-files). Formulas
stand between `$…$` or `\(…\)`, or `$$…$$`, `\[…\]`, `\begin{align}…\end{align}` or a ` ```math ` block
for one on lines of its own; chemistry is `\ce{…}` or `H$_2$O`. A price or `$HOME` stays text. One that is
too wide scrolls in its place, and a copy has its source. As it was written stays what cannot be
drawn, what is longer than 4,000 characters, very deep or very large, and what defines commands of its own.
A page draws about 300 large ones at once, those nearest to where you read. A link that Pi writes as
`[words](address)` names the host that it leads to beside them; a worker's stays text. A picture
elsewhere is a link too. [KaTeX](https://katex.org) draws the formulas. It comes from OMS itself, once
a page has one; what it is and its licences are in `crates/oms-cli/src/web/ui/katex/`, and the
server gives the licences at `/katex/LICENSES.txt`.

OMS asks the Pi processes themselves. Of what they say it keeps only the first 300 bytes of the last
thing said, in memory, for the overview. A conversation that is
open in no Pi now is absent from the live list. A terminal-granted user can still search saved
messages with **Pi history** below. A Pi that does not
answer within 0.3 seconds, such as one that was stopped, is named by its process number. Sessions
of `oms` that no Pi answers for are listed apart: type `/reload` there if the extension is from
before this, or look with `oms --session NAME`.

Every login sees the conversations, also one that only reads. Keys that OMS recognizes are left
out. One of no known form, as that of your own gateway, it knows only if its variable
([`key_env`](providers.md#several-accounts)) is set where you start `oms web`, which then names those that are not.

An open conversation is followed: new words appear after about a third of a second while its Pi
works, and up to about a second after it was idle, or a little later while some Pi does not answer.
For that every open Pi is asked which conversation it has, three times a second while a followed one
is at work and else once, and only while a page follows one. A page that names what is
open, as the overview and the list of projects, asks every five seconds while it is in view; opening a
conversation and each action ask once.

Open **About this conversation → Conversation tools** in the header, press **Ctrl+/ or ⌘+/**
in chat, or type `/tools` on desktop or mobile.
Filter tools by English or Korean name, or search displayed bookmarks and headings without sending
anything. ↑/↓ moves between results. Enter in the search box opens a single enabled result; with
multiple results choose one first. Esc clears the filter, then closes the tools. On a phone tap
the search field to bring up the keyboard.

Pin a conversation, jump to a heading, or use ☆ beside a prompt or reply to bookmark it. This tab
remembers up to 100 sessions and 50 bookmarks each, by ID. A new bookmark never silently
replaces an older one. When space is needed, only an unpinned session with no bookmarks can
lose its reading position. If all 100 are protected, remove a pin or bookmark to free a slot.
On return, the page can restore a position in the loaded page. A dot marks newer replies since
your last visit to the end. **Rename session** changes the actual Pi title on a supported idle
or working session with control access.

- **Search open sessions** (`/search`) reads the latest 50 entries in up to 20 open sessions on
  request, two at a time, and lists up to 80 matches. **Stop search** keeps results already
  shown and does not interrupt Pi. Editing the query clears those results without starting
  a search. Down moves to the first match, Up returns to the field, and Enter on a match
  opens it. If the result belongs to another pane in
  this split, it selects that pane in place without rebuilding the group or moving drafts.
  If you scrolled far enough back to unload the newest messages, selecting a recent result
  reloads the latest page in that conversation. Search again if Pi restarted or the message
  is no longer available. This does not search closed Pi files or tool
  output. **Export loaded Markdown** saves loaded questions, answers and summaries, marking previews.
- **Edit draft** opens a multiline editor. **Preview** renders Markdown; **Edit** returns to your original text. Ctrl/⌘+S saves to the composer without sending. The
  editor and project notes ask before discarding edits on close. The rough input estimate in the tools menu is UTF-8 bytes
  divided by three, not the model’s tokenizer. Click a pasted image to inspect it at actual size.
- **Templates** (`/templates`) and **Outbox** (`/outbox`) store only text you explicitly save in
  this tab, up to 20 items of 8,192 characters each. Edit, reorder, remove, or add one to the draft.
  Ctrl/⌘+S saves the editor. Replacing or closing unsaved edits asks first. Adding a saved item
  to the draft leaves unsaved edits open. The same goes for adding an unsaved project note.
  On internal Back or Forward navigation, browsers that cannot cancel the address change may
  show the destination address while you finish editing. Close the editor to finish navigating.
  The outbox belongs to one session. It cannot recall or change a message already queued in Pi.
- **Editable queue** sends a separate list of up to eight prompts (256 KiB total on updated Pi) to the OMS extension in
  that Pi. During context compaction, press Enter or **Queue** to append text directly. **Conversation tools → Editable queue**
  lets you remove or reorder prompts. A successful manual compaction releases the first prompt once
  Pi is idle. Automatic compaction waits for the current reply to finish. Each successful reply releases
  one prompt after subscription and session checks. A failed compaction, stopped turn,
  changed model or refusal pauses delivery. Reopen to see current state. Another edit or turn
  invalidates a stale save. Closing or reloading Pi discards the list. Pi’s native steering and
  follow-up queues are separate and cannot be edited through the extension API.
- **Hand off** lets you edit a short excerpt before appending it to another open draft in this
  project. Choose the model in that session. **Branch into new draft** opens a separate session
  with a prior question and the loaded text before it, not a clone of Pi’s internal history or files.
  Neither sends anything. Review the resulting text before sending.
- **Fork in Pi** gives you `/oms fork SESSION ENTRY` to run in that Pi terminal with the updated
  extension. It checks the active branch and idle state, asks for confirmation, then switches Pi
  to a new session just before the selected question. It does not rewind the working directory.
- **Split chat** (**＋** in the chat header, the title menu, `/split`, or **Ctrl/⌘ K** → **Split chat**) shows up to six open Pi sessions.
  Each pane uses the same chat, with its own scroll position, older messages, folded tool results,
  search, model controls, attachments and microphone. Chat and tool panes share one inline grid.
  Two fit side by side, four form a 2×2 grid and three, five or six use three columns on wide screens.
  When pane tabs are visible, Left/Right and Home/End move focus without switching. Enter or
  Space selects the focused pane. Screen reader status updates identify the pane and conversation.
  Use **×** in any chat header to remove just that pane. The remaining conversations stay together;
  the last one opens as a normal chat. Closing the selected chat selects the next chat, or the
  previous one at the end. Closing another chat keeps your selection. Neither action stops Pi.
  On desktop, drag a session in the sidebar onto another session to open them together, even across projects.
  Drop a single session onto a group member to add it. Two existing groups never merge on drop.
  Drag a member to **Detach chat** at the bottom of the sidebar to remove it without ending Pi.
  Drag a conversation title or the active terminal tab onto another pane's center to swap positions.
  Conversation numbers follow the layout. Drag to the top/bottom or left/right to divide a pane,
  or to the outer rim to add a full row or column. The highlight previews the destination.
  Drag the expand button to the center instead to switch to tabs. Escape returns to the grid. **Split options** offers diagrams
  for the current pane count, including three above one or one tall pane beside two stacked pairs.
  **Automatic layout** clears the arrangement. On narrow screens the panes switch to tabs.
  Drag the divider between adjacent panes to change their widths or heights. Each stack has its own
  divider. With a divider focused, use the corresponding arrow keys (Shift for a larger step), Home or
  End. Double-click or press Enter to equalize just the two neighbours. The tab remembers the sizes
  for that group. Changing the arrangement resets the dividers.
  The project page groups the same chats. Select a member there to reopen the split at that chat.
  On Overview, split members stay together under their own projects so questions and decisions keep
  priority. For a mixed split each project shows its own members and names the other projects.
  **Open split** returns to the last selection when available. With at least two matching sessions,
  a missing or restarted pane counts as unavailable. Opening the group or switching panes keeps
  unavailable members in the saved layout. Reopen it to check for their return. Adding or removing
  a chat saves the open chats only.
  Use **＋** on hover or keyboard focus in the desktop sidebar, or **… → Open side by side**,
  to start with a specific pair or add to the open group. If Back opens one member on its own,
  adding a chat also brings back its available group members. The **Split chat · N** group sits under
  its project. A mixed group sits above the project list and labels each session's project.
  Its open sessions keep their projects visible under **Active**, without empty expand buttons.
  Group members do not repeat as individual sessions, even after navigating away. The open group
  keeps the usual status indicators and session menus. Choose a row to focus a pane
  or switch phone tabs. Clicking in a conversation selects its row without changing the group URL.
  Leaving the page stops polling but keeps the group in the sidebar. Open a group row to resume.
  The tab remembers up to 16 groups (each with its own session URL;
  session IDs, Pi boots, project IDs and selection, not messages or drafts) across refresh. The
  same chat belongs to only one group. **＋ → Search conversations** searches the loaded sessions
  by title, project, model, PID or ID. It shows up to 40 matches; refine the query for more.
  Arrows browse without moving chats. Escape returns to **Add pane**. Click or press Enter to add
  a chat. A move label shows whether the previous group shrinks or its pair separates.
  Moving a chat to another split leaves the other
  members together if at least two remain. For overlapping groups saved by older versions,
  the most recent one keeps the shared chat. Opening a new split does not automatically
  take a chat from another group. It does not reattach to a restarted Pi. Closing a group
  restores individual rows.
  Reloading a group leaves each conversation's standalone panels closed without deleting their
  settings. The group's tools return with their owners, pins and sizes. Files and review
  return to Project; returning does not start a new shell. Close an individual pane with **×**.
  Escape restores the grid from an enlarged chat. If a tool is hidden behind a chat,
  Escape focuses its return button or tab without closing it. Pressing Escape again never
  disbands the group. Choose **Split options → Close split chat** to remove the group. Removing a neighbouring pane
  with its own **×** does not select that chat or move a following panel there. Removing the
  chat in the page URL changes the address and rebuilds the group with the surviving selection.
  Use **×** to dismiss a saved group while away.
  Signing out also clears the group.
  Use **＋** in a single chat or the split header to add a session or open a tool for the selected chat.
  Choosing a tool from a single chat keeps the chat intact and does not pick a second conversation.
  Each time you open the list it
  lets you search all open chats, with the selected pane’s project first and up to 40 results. **Move from split**
  identifies members of other groups. Live chats stay out of closed-draft recovery.
  With five or six panes the grid uses three columns when the conversation area has at least
  1080 pixels. Long drafts scroll inside a field sized to the pane, not the entire browser.
  **Agents**, **Project**, **Terminal**, **Project files**, **Review** and **Viewer** each occupy a separate
  movable, resizable pane. Open them together, even with six chats. Selecting the same tool again
  targets its existing pane rather than duplicating it. Use the button beside **＋** for the team board,
  layouts and split options. Only outstanding alerts take extra space in the header.
  Agents and Project follow the selected chat when visible beside it, including when returning from
  phone tabs to columns, unless pinned or viewing a run. When reading older messages, resizing or
  expanding a pane keeps the leading message in place where the available scroll range permits.
  Switching phone tabs keeps a hidden panel on its original chat. **Follow selection** returns to
  the last selected chat. A follow-up from a run opens the draft in the matching conversation
  without leaving the split if that conversation is already a pane. If the original conversation
  is unavailable and several others are open in that project, choose which draft to append to.
  A single eligible replacement opens directly. Neither route sends the draft.
  A Pi restart before the first view still requires you to accept the draft before using it.
  Toggling a terminal off with Ctrl + backtick leaves other tools open.
  Shells belong to the project, not the chat. The current page remembers which shell you left open in each chat.
  Active and paused goals appear above the composer. Expand to see turn and worker limits;
  the fraction counts verified criteria, not elapsed time. The deadline is shown in the browser’s
  local time and keeps running during a pause. A plan reset is not proof the goal has resumed.
  A deadline is checked by the core; a turn already in progress may finish later. The web page
  only displays the last reported state. Open Agents for the selected chat.
  **Asking 1** opens the waiting pane and focuses the question, not an answer button. If several
  panes need answers or there are shared edits, unavailable panes or delivery issues, the alert
  opens **Team board** with links to the waiting panes above the assignments. Terminal-only
  questions still need an answer in Pi. **Check** counts affected panes, not messages. It does not
  resend anything. **Team board** lists numbered chats, draft and delivery indicators, goals
  and a snapshot of recent runs. Selecting
  a conversation there moves keyboard focus to its heading without opening the keyboard or
  changing the draft. Split controls come before the conversations in tab order. Task and
  path notes stay in this tab until reload. The split header shows the plan; open its title menu
  for the full text. The board adds parent folders for same-named projects and identifies
  the conflicting pane by number. **Current chat** jumps to its card, leaving the initial
  question list at the top. Matching tasks and overlapping paths in the same directory block
  the worker draft shortcut. `.` means that directory; blank means unspecified. Absolute paths
  under that directory, repeated separators and `./` are compared without resolving symlinks
  or `..`. **Shared edits** counts panes, not files. Expand the warning to see which panes
  reported successful edit/write calls on each path in loaded history. This cannot see shell
  changes or unreported edits. This is not a lock. Check the shared folder messages
  and actual claims before editing. Worker drafts go to the chosen composer for review, not to a model.
  Focus one pane with **⛶** or open its title menu. Phones and short windows use tabs; a dot
  marks new content. When the keyboard reduces the available height, the focused pane stays
  selected. In very short windows, focusing the composer hides the repeated heading until focus leaves it.
  The selected session receives live events. The foreground page also checks all panes every three seconds,
  including background tabs within the split. In **Split options** (beside **＋**), **Pause periodic checks**
  changes the options button to a pause icon. It does not stop Pi or the selected session’s live events.
  On a complete answer, **Quote in another draft**, an icon among its actions, lets you select a pane from the same
  project and append the answer as a Markdown quote. This never sends a message.
  A **!** badge on a split tab means a message needs a delivery check. Opening the tab alone
  does not clear it, retry a send, or acknowledge a failure. A restarted pane must be reopened
  before recovering a pending message into its draft.
  Each pane shares its draft and delivery receipts with the same session in normal chat. Drafts stay
  in this tab across reloads when tab storage is available. Review a split draft before using it after
  a Pi restart. Shift+Enter adds a newline.
  To find a closed pane's draft, including one from a previous Pi boot, open the add-chat picker
  and check **Closed drafts**. Copy the text or confirm discarding it. This never moves the text
  into a new session. For uncertain delivery, check the original conversation first.
  **Send** or **Enter** sends directly to that session without a confirmation dialog, checking
  boot, turn, model and working state. While working, choose steering or follow-up. An old Pi
  extension must be reloaded before it accepts these targeted mid-turn messages. If the outcome is unknown, inspect the full chat before clearing the draft.
  No automatic retries. Different sessions can modify the same project; coordinate writers.
- **Compare sessions** (`/compare`) reads the last 20 entries on each side. Turn on **Live** for
  five-second refreshes while visible. You can copy the current draft text to another open session
  of this project. Comparing does not send. **Ask two models** sends a shared text prompt after
  confirmation to two idle sessions of the same project with distinct selected models. Each
  extension checks its own process, turn, model, permission and billing policy. Each can use tools
  in that checkout. Delivery is independent, not atomic; inspect both results before retrying.
- **Task progress** (`/tasks`) counts up to 100 tasks from the latest loaded Markdown checklist.
  The counter by the draft updates with messages. Tap it for a snapshot and links to the plan.
  In a registered project, **Project board** keeps up to 100 manual cards across that project's
  conversations in this tab. **Import checklist** skips duplicate labels and does not overwrite
  progress. Move cards between To do, In progress, Review and Done. **Undo** reverses the last
  board edit while open. **Draft** only adds the card to the composer. Nothing runs, changes
  the original checklist or synchronizes with workers. Signing out clears the board.
  On a narrow screen swipe left across ordinary message text to open conversation tools.
- Pictures under a chat message share one horizontal strip. Scroll sideways to see more, select a
  thumbnail to enlarge it. Open a report to download it from the panel. Text links remain clickable.
- **Gallery** (`/gallery`) collects up to 80 files and 20 messages with pictures from loaded history.
  **Project notes** (`/notes`) saves 16,000 characters per project in this tab, not in Pi’s rules.
  Add them to the draft explicitly. **Saved conversations** (`/archive`) searches and exports
  snapshots of loaded text. Trash, restore and permanent deletion affect only those copies.
  Up to 30 snapshots share a 1.5-million-character limit including trash. Logging out clears both
  notes and snapshots. Neither syncs to another device or searches closed Pi session files.
- **Files & changes** (`/files`) lists paths from loaded tool calls, recorded reads and recent
  session checkpoints. The file tree shows up to 150 matching paths. If a local file and a
  recorded read share a path, choose **local** or **recorded** separately. A **path** label
  means no recorded read is available. Selecting a local folder indexes up to the first 1,000 files, skipping hidden
  paths, `node_modules` and `target`. The preview reads up to 32 KiB locally. Only **Attach file**
  or **Attach** beside a local suggestion uploads it. Type `@` and part of a path at the end of
  the draft; Tab inserts the first matching path as text, not its contents. **Failures** (`/failures`) extracts file:line hints from failed
  tool output. Select one to find a matching recorded read or local source. Code blocks have Fold,
  line numbers (up to 2,000 lines) and Copy. **Edit a copy** downloads edited local text
  without writing to the project. **Draft a diagnosis** quotes the error into an unsent prompt;
  it never reruns a tool. Reply links to changes use recorded session and reply IDs only.
- **Agent board** opens the live agent panel. **Session activity** (`/activity`) compares reported
  token totals and time from question to reply by model for loaded messages. Times include waiting
  and tools; the running tool clock measures only what this page observed. Context history shows
  the last 30 changes in reported percentage during this visit. Positive Pi cost estimates are
  not bills. Output tokens per elapsed second include waiting, not just generation. **Timeline**
  shows recorded agent events and teams; **Jobs → Compute & GPUs** brings up machine readings.
- In **Settings**, **Interface spacing** changes list and section spacing independently of chat text and line spacing. Choose Compact, Normal or Roomy.
  The same sheet chooses the theme, notices and saved conversations, logs out, adjusts the font and width of the conversation, sets the language of voice input and switches the
  navigation, action buttons, workspace tools and many section headings between English and
  Korean. **Language** changes the interface, not your messages. Until you choose one, a browser
  set to Korean starts in Korean and any other in English; a mobile push is always in the
  language of the browser. Changes to text size and spacing keep the leading message in view
  when possible. Preferences are saved per field; reload to pick up changes from other tabs.
  Some descriptions, confirmations and errors remain in English.

- **Favorites** moves up to eight commands to the front of the tools dialog. Alt+1 through
  Alt+9 in the composer append the corresponding saved template, never send it. **Project style**
  changes a project's tile. **Remember for project** in the model picker saves a preference, not
  a model change. Select it again and press Apply; only models in Pi's current list are offered.
  These preferences live in this tab and are cleared at logout.
- **Focus mode** removes the desktop navigation. **Tool timeline** pairs the last 150 loaded
  calls with recorded results. **Reply history** compares loaded answers and shows branches made
  with **Branch into new draft** in this tab. This is not Pi's internal session tree.
- **Edit and resend** sends a *new* text-only turn after confirmation, not a history rewrite.
  It leaves the original and current draft intact. Inspect the session if the outcome is unknown.
  **Suggest title** uses the first loaded prompt locally and does not rename until submitted.
  **Since last visit** lists new replies and failures in loaded history. After five minutes away,
  new activity puts a small dot on **About this conversation**. Open that menu to read or dismiss
  the recap without taking space from the message box. **Connection check**
  shows the browser, overview, session list and Pi state. Refreshing does not retry a send.
  In a split workspace, the connection warning shares the available height with the chats
  and tool panel. **Refresh status** requests the overview, never resends a message and
  leaves drafts in place. If delivery was uncertain, check the conversation before resending.
- On a phone, swipe left across message text for tools. Swipe right in a split to cycle its chats
  in display order without leaving the group, even across projects. Outside a split, right cycles
  open sessions in the project. Horizontal strips, code, math and zoomed pages keep their own gestures.
  In **Gallery**, pinch to zoom, pan or use Fit, then swipe or select Previous/Next.
  Installed browsers supporting app shortcuts can open Projects, Inbox or Jobs directly.
- **Agents → Insights** shows team membership, ended counts, the oldest waiting run, success
  counts and mean measured run time on this page. Cancellations and unknown outcomes are not
  scored. Review up to eight selected reports and compare the first 300 reported paths per patch.
  A shared path is a warning, not proof of a conflict. This cannot see unsaved edits. Retry builds
  a draft for selected failures only. Review and send it to Pi yourself.

The following **Conversation tools** require a terminal grant, not just control. The server uses
only active registered project roots. Their requests are logged by operation, not by input text.

- **Pi history** searches saved user and assistant text in Pi’s default session directory for
  the exact project, including inactive branches. No tools, thinking or custom session paths.
  Pages scan up to 64 files and 32 MiB, returning up to 100 excerpts. Continue with the next
  page even if the first has no matches. Malformed or oversized records can be skipped.
- **Project files** lists tracked and non-ignored files in pages of 200. Folder counts and
  **Expand all** / **Collapse all** apply only to the displayed page, in both the side panel
  and the editor. In file trees, Up/Down move between visible rows, Right expands or enters
  a folder, Left collapses or returns to its parent, and Home/End jump to the first/last row.
  **Back** from a file opened in the panel returns to that panel. Filters accept up to 256 UTF-8
  bytes. If the server is busy the panel labels and keeps the previous list; retry the filter
  or page button to refresh it. No hidden paths,
  private filenames, symlinks or hard links for editing. Review and confirm replacements of
  owned UTF-8 text up to 48 KiB. The editor shows unsaved changes, lines and UTF-8 size. Ctrl/⌘+S
  asks before saving and keeps the editor open, so the file can be staged at once; Back, Close and Esc ask before discarding edits. If the file changed, reopen
  it. Ctrl/⌘+F searches literal text. Enter and Shift+Enter move forward and back without
  editing. Select the line-number result to focus the match in the editor. **Preview** renders unsaved Markdown; **Highlight** previews supported
  languages with line numbers up to 2,000 lines. **Pin beside chat** keeps a read-only snapshot;
  open Terminal for a third pane at widths of at least 1,380 px. **Stage this file** stages
  its entire saved version, replacing any partial staging of that path.
- **Preview server** opens an explicitly reviewed HTTP(S) address from your browser. It does not
  proxy requests, expose a port, start a server, or make a remote localhost reachable.
- **Git & PRs** shows staged and unstaged diffs at the registered Git root. Switch between
  unified and side-by-side views for up to 2,500 rows. For previews with up to 500 unified hunks,
  choose a location or **Next unreviewed**. **Reviewed** tracks the current preview only, not an
  approval. **Quote change in draft** appends the selected hunk (up to 12,000 characters) without
  sending it, staging it, publishing a comment or closing the review. Refresh keeps your place
  and review marks only if the displayed Git snapshot matches. Re-read any file selected for
  staging. The form keeps unsent text while the dialog is open, even across a branch switch;
  check the target before confirming. Closing discards that text. For simple modified and untracked paths
  select a file to re-read and confirm before staging; use Project files for other names. You can create
  and switch to a new `oms/` branch, commit the reviewed index on such a branch, list open
  GitHub PRs, or open a draft PR from an already pushed branch with the host’s `gh` login.
  No automatic push or merge. Normal Git hooks can run. Coordinate with other writers.
- **Sync reading list** is explicit and shared across terminal logins on this server. Publish
  one tab’s pins, bookmarks and read timestamps for all projects, then load on another device.
  Compare the session, pin and bookmark counts before confirming. It replaces the destination,
  never merges silently. A stale publish fails. Logout clears the
  local index, not a shared copy. No drafts or message bodies are synced.

The tab keeps drafts, attachments and pending message receipts for up to 40 conversations,
worker runs and project boxes combined. At capacity, opening another conversation still lets
you read it. Use **Ctrl/⌘ K → Manage drafts** to find local records even if the session has
closed. The **Drafts** filter includes the manager when records are missing from the open chat list.
Quick switch shows no draft text or attachment names. Inside the manager, search names, IDs,
text previews and filenames. Images are identified by their dimensions, without fetching them.
**Manage drafts** lets you open a record, copy its text or confirm dropping a
draft and its attachments. While dictation or text composition is in progress, the manager
won't offer deletion. If the browser refuses clipboard access, the full text is selected for
manual copying. A session marked as absent from the list can still lead to the local recovery
view. A restarted Pi must not be mistaken for the previous one. The draft manager never
clears delivery receipts. Check those in their original
conversation or run. In a closed conversation, **Copy text** copies the full unsent or uncertain
message without changing its delivery record. **Remove receipt…** asks before removing a local
record. It does not recall or cancel a message. Nothing is automatically resent.
If the browser cannot store a delivery receipt, the chat or worker composer won't send, even
for a retry or terminal snapshot. Free space or copy the text before leaving. Moving a draft
requires saving the destination first; a failed destination write leaves both drafts alone.

In an empty draft, press ↑ to recall a prompt and ↑/↓ to browse up to 30 complete text-only
prompts loaded in the conversation. Editing ends recall. To append an older prompt to an existing
draft, use **Add prompt text to draft** beside the prompt. Use **Quote** on a complete reply
to append a Markdown quotation. Select text within that reply first to quote just that part.
Before editing, use **Undo** or Ctrl/⌘+Z to remove the last addition. Attachments stay in the
draft. Nothing is sent until you send it.

Use **Copy prompt text** or **Copy reply as Markdown** to copy the source of a complete message.
Tool arguments, results and terminal command blocks have their own copy buttons for the text
shown, not any omitted output. With a mouse and room beside the message, hover or use Tab to
reveal a floating toolbar. On narrow screens and touch devices, the controls stay visible.

With two or more loaded questions, the left rail has a mark for each prompt and its answer.
The longest mark shows the current question. Marks taper away from it along the sidebar edge.
Hover a mark for a preview or click to jump. Tab enters the rail once. Up and Down preview
adjacent questions, Home and End preview the first and last loaded question, and Enter jumps.
On a tablet, tap the rail to choose by text instead of guessing which mark to hit. A phone has
no rail.
**About this conversation → Jump to question** opens the same searchable list everywhere. Type to see
the matching passage, even late in a long question. Enter opens the first match; use Up and Down
to choose a different one. The positions are relative to the loaded messages. Scroll up in the
chat to load older questions. If you jump while reading earlier messages, **Back to reading**
returns to the previous message and offset while that message is still loaded.

The chat title opens a list: search, jump to a question, split the chat and open conversation tools, then rename or start a session. **Session info** expands in place with context, the latest loaded compaction, model, terminal and Pi sign-in. The **CTX** button and `/context` open that section directly.

At the bottom of **About this conversation**, a terminal login can **Close session** or **Delete chat**.
The **⋯** beside each unambiguous session in the sidebar also offers these actions and **Rename session**.
Choosing an action on another session opens that conversation for review first.
**Rename session** is also in the chat title menu, including **⋯** on an unnamed session.
Use **↑**, **↓**, **Home** and **End** to move within the open title menu without scrolling
the chat. **CTX** or `/context` focuses **Session info** directly. **Esc** closes the menu.
It changes only the display name, even while Pi is working. You can start typing while Pi is
busy. Saving rechecks the same Pi process and original title, then uses the latest turn so a
new turn during editing does not discard the edit. Wait during compaction, handoff or a pending question.
An older Pi extension may still require idle; reload the extension when the current turn finishes.
**Close** and **Delete** ask for confirmation and exit the idle Pi process, not just this browser tab. Close keeps
history. Delete renames the current Pi-managed log with a `.deleted-…` suffix in its own directory,
so it is absent from the picker but recoverable, not securely erased. Neither action deletes
project files, other sessions or OMS run records. Finish active agents and goals first.
Delete also clears the conversation’s draft in this tab when Pi confirms shutdown.

If another session is open in the project, **Hand off before closing…** lets you edit the last
four loaded messages and append them to its draft. This sends nothing. Confirm **Close session**
separately to switch to that draft, or go back to leave both sessions open and keep the draft.

While Pi works, the empty message box shows **Stop** instead of **Send**. Typing brings
**Send** back. Enter in the box never stops Pi. With a draft, the arrow beside the button opens **Message
options**. Choose **After this step** (the default) to guide the current response, or **After
this response** to queue a follow-up. The send button then reads **Queue** while Pi works.
If Pi pauses for a question and resumes the same turn, the previous timing returns. A new turn
starts with **After this step**. **Stop current response** in that menu stops Pi
without sending or discarding your text. If Pi restarted, you can stop the new response from
the restart notice without accepting the previous draft.

**Questions.** With a control login, answer an OMS confirmation above the draft with **Yes**
or **No**. This covers notes, schedules and proposed replies to workers. Goal check commands
also require terminal access: choose **Review commands…** and read them before approving.
The first answer in Pi or the browser closes that question. This never sends the draft. If the
answer is uncertain, check Pi rather than trying again. Questions that cannot be shown in full,
payment, sign-in and other extensions' dialogs stay in the original terminal. For plain choices,
yes or no or a line of text, the page also links to pi-mobile where available.

## Commands and tool panes

Use **＋** to add a tool. Phones show one pane at a time; switch between them in the top row.
On desktop, the browser remembers the open tool panes and their layout **for each session**. A second conversation in the
same project has its own layout. The browser tab remembers Markdown document IDs and offsets,
not contents. Restoring them needs terminal access and a matching link in the loaded messages.
Restoring a terminal never launches a program. Escape goes one step back.

**Layouts** (conversation tools, split options or Ctrl/⌘ K) switches between development,
review, multiple sessions, monitoring and focus. Development opens Files and puts the terminal
below the chat when you next select Terminal on a large screen. Use **Dock right** or **Dock below**
in **Terminal settings** on the shell tab row. Drag the left or top edge, or focus the separator and use the corresponding
arrow keys. The panel remembers width and height separately. Double-click the edge to reset that size. Arrow keys on the pane tabs move focus without opening a shell. **Resume panel** brings back the open tool or a recent view.
The quick switch also offers **Next question** when Pi asks and **Next failure** for inbox items.
The latter skips failures marked as seen in this browser. It can find failures even when there
are no pending decisions, and opens the inbox if no matching run remains.

The panel header identifies the project and conversation. In a split, Agents and Project follow
selection unless pinned. An open run, file, diff or terminal stays with its owner. Select the
owner name to return there. With terminal access, use the file icon for the project tree and
editor, or the branch icon for a Git snapshot (including changes by other sessions). A **Diff**
link below a reply opens only its recorded checkpoint. Modified clicks still open the full page.
Switching tabs retains the current review. Refresh resets marks when the Git preview changes.
If the server is busy (503), the panel labels and retains the earlier Git preview.
Closing the panel discards the snapshots. Files and reviews are not fetched on reload.

**Hand off** sends no message. Check the preview, then choose another open chat in the same
project to append the excerpt to its draft. Available for selected saved code, diff text,
loaded tool results and frozen terminal text. The split header warns when successful edit or write
calls in the loaded conversations name the same path in the same directory. This is a history
hint, not an active file lock: shell edits, path aliases and unloaded messages can be missed.
The team board links failed runs in the recent snapshot to their details.

**One project, several conversations.** For a follow-up, stay in the same chat. For an independent
task, hover over the project in the sidebar (or Tab to it) and press **+**. On a phone the
button is always visible in the drawer. You can also choose **New session** in the conversation
menu or the project's Pi sessions, or use `/new`. Confirm the project before starting. It starts a separate Pi process in that project and leaves the others
running. Choose another open conversation from the sidebar or `/resume`. Each has its own draft,
history and agents. They share the checkout and the project's resource budget: avoid having two
sessions edit the same files. A timeout may mean Pi is already starting. Check the sessions list
before starting another. The web limit is 20 open OMS terminal sessions in total.

**Commands.** Type `/` for a scrollable list above the input, then type to filter. Tap a match,
use Up/Down and Enter, or press Escape to keep the draft. Tab completes a unique match.
Enter also runs an exact command. `/help` opens the list.
With terminal access, `/reload` requests a reload of the selected interactive Pi, not a page refresh.
It never sends a model prompt or terminal keystrokes. Finish work and clear any terminal draft first.
The request is not retried if Pi gets busy or the selected turn changes. Older extensions need one `/reload` in Pi's own terminal. In the main chat, Enter or Send
sends your message; Ctrl+Enter or Shift+Enter adds a new line. Enter used to finish composing
text does not send it. This does not change shell keys or the separate worker instruction box.
`/swarm` and `/swarm board` show the current session's OMS board. They do not start AGY or send a message. **Ask Pi** adds a run reference and a status question to your draft, not to a shared worker feed. Goal progress counts verified criteria, not finished workers.

**Agents → Messages** or `/swarm messages` opens the Pi board for a control login. **Refresh** reads the current session’s copy. **Post** shares plain text (up to 2048 UTF-8 bytes) with all listed Pi sessions in this exact folder, not every project or worktree. A changed roster must be refreshed before sending. `@all` or a single `@PID·suffix` chooses who is notified, not who can read it. For private messages use `oms_sessions send` in Pi. Posts are untrusted data, not instructions. No model starts, and no worker is steered. For a supported running worker open its run and use **Tell it** separately.

Closing asks before dropping unsent text. If a post is pending, reopen Messages in the same conversation and Pi boot to see its result. An unknown result keeps a copyable, read-only note. **Refresh** can confirm a local copy, not receipt by other sessions. **New note** asks before clearing that copy and never resends it. These checks live only in this tab’s memory until reload, login or sign-out. Check the feed before posting again. For larger groups expand the public audience to see everyone. If refreshing changes the audience while you type, review it and select a notification target again.

Each Pi keeps up to 64 posts in memory for 30 minutes or until it leaves. There is no late-join backfill. A receipt means a peer stored the post, not that a model read it. Unconfirmed delivery is not retried automatically. Never post secrets. The board is not a connection to AGY's internal storage.

`/agents`, `/project`, `/terminal` and `/resources` open their panels. `/status`, `/projects`,
`/usage`, `/machines` and `/jobs` go to those pages. `/session` and `/context` show session info;
`/find` searches loaded messages, `/copy` copies the last complete reply in view and `/hotkeys` lists web keys.
These are web actions, not text sent to a model. For `/compact`, extension
commands or other Pi-only actions use Pi's original terminal. The chat never forwards unknown
`/` or `!` lines or injects keystrokes into a shell.

**Model & effort.** The conversation header shows Pi’s state, model and thinking level.
Click the model in the header, or type `/model`. When there are more than six models, filter by
provider and model words. Enter selects a sole match but does not apply it. The full name of a
new selection appears below the fields so you can check it before applying. When Pi is idle,
choose a subscription or local model and a supported
thinking level, then **Apply**. This changes this session, not the defaults or workers. The chip
shows what Pi reports, not a guess about what a provider served. On an older Pi extension,
use `/model` in the original terminal. After updating the extension, use `/reload` there when idle.

**Agents** opens a status board for this conversation in this project, with running work first. Each agent shows the provider and model, distinguishing the selected model
from the one the provider reports serving. A selection alone does not confirm what ran.
A dot means at least one appeared in the latest activity snapshot; without a
dot there may still be more. Scroll near the bottom to add 50 older runs at a time (up to 500).
When this session has an active or paused goal in this project, **Agents** shows a compact
summary. Expand it for the objective and turn count. The verified count excludes items only
marked done. The parallel limit, when set, is the goal's worker cap, not available capacity or
an instruction to launch workers. The board uses stored facts, not new checks or model calls.

**Load more agents** also works with a keyboard or when the results fit without scrolling. A run
opens in the panel with its report, progress, changes and buttons; **Open as a page** gives it the
window. Scroll down for older **Activity** events. In **Output**, scroll up toward the start
of the loaded text for earlier lines. **Find in output** searches the retained pages, including
lines not currently rendered. It lists up to 40 matching rows, newest first. Choose one to reveal
and select the match. Very long lines are searched in pieces. It does not fetch more pages.
New output can arrive while you select a passage to copy.
Selection is limited to retained pages: paging far enough to discard the selected page or jumping
to a different part of the log can clear it. The buttons remain as keyboard alternatives. This works
for read-only logins too. It lists OMS runs with a matching session ID, not unlabelled runs or work started
inside another app's own terminal.

Search loaded tasks, names, models, providers, teams, run IDs, activity and displayed status or patch labels. Pick a team or **Sent alone**, then
tap a stage count to filter or tap it again to undo. The counts appear when the loaded agents are in more than one stage. **Clear filters** restores all loaded cards.
The same filters apply to **Timeline** (newest event first), **Insights** and **Review results**
(up to 500 loaded matches). From search, Down focuses the first result and Enter opens it.
Going back restores the filters and returns to the selected card or event when still available.
If a new run shifts a page boundary, the panel keeps the older part of the last matching list
visible while refreshing it. A failed replacement request drops that temporary list.
Review 1–8 runs at a time. **First 8 failures** replaces the selection. The selection folds
while reports load. Results show the reported model when known, errors, failed check output
and the report separately. Shared paths only cover returned patches; unavailable or partial
lists mark the comparison incomplete. Reopen the selection to change it and clear those results.
**Ask Pi** and retry actions bring the draft into view without sending it. Success is an
execution status, not acceptance: an undecided patch needs attention and a failed check
still goes under **Failed**. Filtering neither requests more runs nor starts workers.

**Overview → Accounts** (top right). Opening Accounts with a control login checks the host's default Pi login for Codex, Anthropic and Google AI Ultra via `pi auth check --no-refresh`. The overview alone does not probe. Connected means Pi reports local readiness, not that a provider accepted a request or that a plan covers it. Unknown includes a missing CLI, disabled Pi, a custom Pi home, or an unsupported response. Claude Code and AGY use separate logins.

**Choose provider → Add to Pi** registers a key with the current host user's default Pi profile. Use it across projects in ordinary Pi sessions on that host, not on other hosts or in custom profiles. The option appears only if the official CLI explicitly reports no credentials for the selected provider. OMS checks again at launch and refuses an existing OAuth login, key or unknown state. Do not run another login while completing registration. This does not change billing permissions, the default model or worker accounts. Standalone Pi outside OMS may incur charges under that provider's terms.

**Separate keys → Add key** keeps the default profile unchanged. Both actions start the official `pi auth login <provider> --api-key` on the host. Enter keys only at Pi's private prompt using the SSH attach action below, never in web chat or the web terminal. Pi manages separate profiles under OMS state: `pi-console` for existing Anthropic Console keys and `pi-key-<provider>` for others. Each provider has four numbered key slots. Existing keys stay in slot 1. Choose an empty slot to add a second key, or a saved slot to replace that key only. The selected slot is used for the new session; there is no rotation or fallback. OAuth is separate. The total counts confirmed saved slots, not unique secrets. A `+` means the total may be higher; `?` marks a provider with unchecked or unknown slots. Opening the panel checks up to eight existing key profiles, at most four concurrently. Selecting a provider checks only its slots. Missing profiles need no Pi subprocess. The web API takes a provider ID, never a key. Saved means local Pi status, not proof of a valid balance or a live request.

A saved slot can have a label (Personal, Work, Research, Testing or Backup) and a star for the default selection in this browser. These preferences belong to the slot, not its contents: replacing the key keeps the label. Only numeric choices are stored locally. An empty or unchecked slot cannot be restored as the preferred paid key. Always check the selected number before launching; the star never starts a session or changes Pi's default credentials.

The list is reviewed against Pi's built-in providers with `auth.apiKey.login`, not arbitrary extensions or endpoints. Installed versions can differ. For example, use OpenAI for an API key, not the Codex account login. TypeSafe supports classification, not a main chat session. Some providers need additional setup, such as an endpoint or region.

Registration alone cannot enable paid sessions. With permission for the selected provider as a paid Pi main model (see [providers](providers.md)), a terminal-authorized user can choose a project and explicitly start a **New paid API session**. This opens a fresh Pi with the separate profile, not a change to the current session, a new worker account or automatic fallback. The project must allow Pi and that provider. API tokens may incur fees beyond credits. Check provider limits first; OMS does not enforce a dollar cap or know the remaining credits. The existing `allow_main_providers` setting applies to all Pi mains for that provider, including OAuth, not just this key.

**Sign in** requires terminal permission. It starts `pi auth login` for the selected provider in a private tmux terminal on the host, not a web shell. Only one can run at once. The pending panel shows the provider and scope. Expand **How to reach the private terminal** only if needed; **Copy connection command** is for an SSH session on that host as the same user. Follow Pi's prompts there within five minutes, or press Ctrl+C there to cancel. Closing the dialog does not cancel. The page checks for the end of the private session, then checks Pi again; use Refresh to check sooner. A session ending does not itself mean success. OMS does not read the terminal or receive OAuth links, callbacks or codes.

**Pi sign-in.** Open the conversation menu (the title arrow or **…** when there is no separate
title) and choose **Sign in to Pi**, or type `/login`. This is separate from signing in to
OMS or to a worker CLI. The current model's login method comes from Pi's local registry:
OAuth, configured (some other method), missing or unknown. It is not a check with the
provider, proof that a token still works or permission to spend money. An older Pi may
need `/reload` in its original terminal to report it.

1. Choose a provider, or leave **Choose in Pi**. The shortcuts are the native account
   methods this Pi offers for plans OMS recognizes, plus **Claude · metered** when available.
   `/login anthropic` is native Pi OAuth. Pi warns that it draws on per-token extra usage,
   not Claude plan limits. Signing in neither permits spending nor adds it to the web model
   picker. For plan work, ask Pi to delegate to the official Claude Code CLI instead.
   **Copy** copies only `/login` or `/login PROVIDER`. It doesn't send or run it.
2. Enter it in **Pi's original terminal**, on the host or over SSH. For a session opened
   by OMS, the panel shows how to reattach. Choose **Sign in with an account** if asked.
   Open the provider page Pi gives you. If the browser is on another device, follow Pi's
   instructions for a device code or return the redirect directly to Pi in that terminal.
   Never put sign-in links, callback URLs, codes or keys into chat or the web Terminal.
3. Choose the model with `/model` in Pi. The panel follows changes in this session. Use
   `/logout` in Pi to remove a login there; logging out of OMS does not do so.

Without an open session, use `pi auth login PROVIDER` in a host terminal. For example,
`pi auth login openai-codex --no-browser` asks Pi for an alternative to opening the browser.
For [another configured account](providers.md#several-accounts) use `oms cli ACCOUNT`
and `/login` there instead. Pi stores and refreshes its own credentials.

**Project** shows the branch and changes in Git, the goals and what was changed, as the page of
the project does.

On desktop, drag the boundary between the conversation and the right panel. Its width is
remembered for this session independently of the navigation width. You can also focus the
boundary and use the arrow keys. Double-click to restore the default split. A phone or an
expanded panel uses the whole screen instead. In **Settings**, set **Chat text**, **Panel text**
and **Terminal text** independently. Choose 85–140% or return any one to 100%. These preferences
stay in this browser. The percentage beside the shell tabs controls the same terminal setting,
even in full screen. The terminal fits its rows and columns to the new character size.

Click **Computer** at the top of the left sidebar or use `/resources` to see a small popover
without switching tabs. Press Escape or click outside to close it. It shows the computer as
the overview does, and its load, free swap and pressure. On Linux with an
existing [project scope](usage.md#limit-compute-use) it also shows kernel counters and
limits. No reading means unknown, not zero. No other machine is contacted.

**Clusters** (`/clusters`) next to it shows the last saved CPU, memory and GPU readings for
registered clusters and machines, not a live inventory. Disabled and expired entries are separate.
Overview shows at most two readings per login: the weekly window with the least remaining
and the tightest other period, or the two tightest readings when all periods are of one kind.
**+N** shows every reported window for that login. When there are no hidden windows,
the expand icon still opens the full names on a phone. The open list follows the same readings
as Overview. An expired reading or a reset without a new measurement shows as unknown,
not a replenished allowance. Model groups are never averaged.

**Plans** (`/plans`) shows remaining subscription allowances, reset times and the week's recorded
worker use. In a narrow phone chat the buttons give way to the title: open
**Machines** or **Usage** in the drawer. Opening either
popover contacts no machine or provider. In **Clusters**, clicking **Refresh** at the top
immediately checks enabled machines via SSH, one at a time, without a confirmation dialog.
Read-only logins get **Refresh** for saved readings only. For control logins the popover also
shows the countdown to the next automatic check, even if the previous check got no answer.

**Terminal** is off by default. Only enable it for a person you trust with a full shell as
your Unix user, on Linux with tmux. The initial directory is the project root, **not a
sandbox**. Use a trusted browser on this host or Tailscale with HTTPS.

```sh
oms web --control --terminal              # opt in at startup; do not use --open
oms web link --control --terminal         # explicitly grant another login
```

In this mode a normal control login cannot read or type into the panel. The extra grant
expires in eight hours or at logout or server restart. This does not shorten the control login.

For a personal, untagged Tailscale computer there is a **different** opt-in:

```sh
oms web --tailscale --control --owner-terminal
oms web link --control        # only when you need a new control login
```

Use the HTTPS address through Tailscale Serve. A control login you already have there works
on reload, including after a clean restart with the same option. There is no separate shell
code or eight-hour timer. Logout, revocation or expiry of the web login ends access. On
startup OMS checks the owner with the local Tailscale daemon. Each request must carry that
exact login from Serve. Restart after changing the server's Tailscale account. No shell for
read-only logins, other accounts, missing identity, or the local port, even with a control
cookie. Do not put another proxy in front of this mode. Never share the login: **a lost or
compromised device signed into both accounts can run commands as you**. To turn this off,
restart without `--owner-terminal`.

Click **Terminal**, enter `/terminal` or press <kbd>Ctrl</kbd> + <kbd>`</kbd> in a conversation to go straight to a shell.
The same shortcut hides a connected terminal without ending the shell and returns focus to your draft. Switching back from another
tab keeps your selected shell. Reopening the panel connects to the first live shell for this
project, or starts one if there is none. Click **+** for another independent shell
and switch with the numbered tabs. With multiple tabs, **Split terminal** moves the active tab to
its own pane. Up to six terminal panes can share the grid. **Merge into tabs** brings a separated
terminal back to the original pane. Neither action starts or ends a process. Leave the terminal
open when switching conversations in the same browser tab.
Returning to the same Pi session checks the live shell list and reconnects to the exact shell you left,
without replaying input or taking keyboard focus. It never substitutes a new shell in the same slot.
Reloading the same tab also resumes the previously connected shell. A hint in tab storage
contains only the project, conversation, Pi boot and a partial shell ID, never input or screen contents.
The login must still have terminal access and exactly one live shell must match. If that shell has
ended, the empty tile closes instead of occupying workspace or starting a process.
Use **＋ → Terminal** to start a new shell. Logging out clears the hints.
The project sidebar lists live OMS web shells by number. Select a row to reconnect to that exact
shell, never to start a replacement. A CLI running inside it shares the row. Hiding a pane keeps
the row; ending the shell removes it.

The single header row keeps the shell tabs, **+**, **Terminal settings** (sliders), expand and close together.
Open settings to see the project and conversation, jump back to the conversation, change the text size,
choose a docking position on wide screens, paste text or see attachment instructions under **About this terminal**.

**Terminal settings → Share terminal with Pi** follows the visible shell in a local preview.
Use **Freeze and edit** to stop it, remove sensitive lines and optionally ask a question. Selecting
text in the terminal before opening the preview starts with just that selection, already frozen.
An empty excerpt or a message over the limit disables sending. The count includes your question,
UTF-8 text and the quote prefix on every line. Sending returns you to the latest messages without
replacing your chat draft. Only **Send snapshot to Pi** shares it, once. The message goes to
the selected model and stays in Pi history. This is not continuous model access, keyboard control,
or a recording. No extra polling is needed. Closing the preview without sending discards it.
Hover over a shell tab or focus it with the keyboard to reveal **×** (always visible on
touchscreens). **×** closes that shell immediately, including its foreground program. Unsaved
work can be lost. Closing an active tab switches to a neighbour, never a new shell. To leave
shells running instead, use **Close** in the panel header.

Type the name of a CLI in the shell to run it yourself.
A program started this way uses its own permissions, account and billing settings, **not**
OMS worker checks. Never enter passwords, keys or login codes here.
Redaction cannot recognize every secret or recover what is off screen.

Type directly in the terminal. Enter, arrows, Tab, Escape and Ctrl+C go to the program, not
Pi. Use your browser’s Paste shortcut (Ctrl+V or ⌘V) or the clipboard button. Only the
button requests clipboard read access; the browser may ask for permission. Paste drops
trailing line breaks and never adds Enter. It keeps indentation, tabs and blank
lines, converting CRLF and CR to LF. For a tab or a line break, the application
must have bracketed paste enabled and tmux must report it (`bracket_paste_flag`,
e.g. tmux 3.7 or later). Otherwise nothing is pasted: wait for the prompt, or
use Pi chat or a file. Other control characters and oversized pastes are refused, not
truncated. One paste takes up to **256 KiB** of UTF-8 text. It travels separately from keys
(4,096 bytes per batch). tmux adds paste delimiters when the program requests them. The
program itself may have a smaller input limit. **Expand**
fills the window; **Restore** returns to the side. On phones it fills the screen from the start.
Resizing also resizes the host PTY (20–300 columns, 4–100 rows). Bash starts without user
startup files. The screen is a refreshed tmux viewport, not a byte stream. A redacted frame
can lose colour and cursor position.

Scroll up, swipe down or press **Shift+Page Up** to read earlier shell output. This fetches a
read-only snapshot (up to 1,000 rows above the screen, 1 MiB total), not a recording. The shell
keeps running. Scroll to the bottom, press Escape or End, or choose **Back to live** to type again.
In a program that requests SGR mouse events, the wheel scrolls the program instead. On an alternate
screen without mouse tracking, a gesture sends Page Up or Page Down. Whether that scrolls depends
on the program. There is no extra history for a program that just redraws its screen.
After an uncertain delivery, choose **Read the screen again** before typing. Switching to
another panel tab and back does not dismiss the warning. Keys are never replayed.

The web binary embeds [xterm.js 6.0.0](https://github.com/xtermjs/xterm.js) (MIT) for keyboard,
IME and rendering, loaded only once a terminal opens. `python3 scripts/vendor-xterm.py FILE`
reproduces it from the pinned npm archive, using CSSOM instead of inline styles for the strict
content security policy. The browser does not fetch scripts or fonts from a CDN.

Closing the panel leaves the work running. Select the same shell in the same project to resume it,
from any login with terminal access, also after a restart of the web server. Type `exit` at the shell prompt to remove its tab. Each shell uses a
separate tmux server, never one of your
existing sessions. Logging out ends none. The host can also attach with the command shown in the panel.
Up to 48 live terminals per web server. A new shell starts interactive Bash with the
user's login profile, or with `.bashrc` when there is no profile. As in a normal login,
the profile must source `.bashrc` for its aliases to apply. Reconnecting does not rerun
startup files. `HISTFILE` starts as `/dev/null`; startup files may override it and
programs you run may keep history. The web action log records neither input nor screen.

## Talking to Pi in pi-mobile

Where a session of Pi is open in a project and shares itself, the page of the project links to
pi-mobile. A conversation in which Pi asks something that pi-mobile can show links to it too, while it answers. The link
opens the list of all sessions that it shares, not one of them. OMS reads the port and `publicUrl` in pi-mobile's settings and looks
whether something listens there. With `--tailscale` it also asks Tailscale for pi-mobile's
address, once, when it starts.

## Where its files stand

"Details" at the top of the page of a project also shows the branch and commit of its directory and how many files are
changed, as Git says without changing or fetching anything, not even its index. It is read when you open the
page and once a minute, not at each change of a run. Of a directory that is gone, or holds another
repository now, nothing is said.

## Tidying the project list

In **Projects**, Back restores the search, status filter, order and archived-project toggle
for that visit. A new visit starts unfiltered. The tab keeps up to 32 recent filtered visits
across Projects and Inbox in memory; neither search terms nor folder paths go into the URL
or browser history. Reloading or signing out clears those settings. The default order uses
the server ranking, including pinned projects. A queued run keeps a project visible in the
overview and the active sidebar without increasing its running or decision count.

The arrow by a project folds its sessions without closing them. Use **Collapse all**, **Expand all**
or **Current only** above the list. A folded row still shows activity or a pending decision. This
browser remembers the last 100 folded project IDs. Idle temporary and cache projects are under
**Temporary (N)**. To group favorites at the top, open a project and choose **Pin project**
under **In the project list**, or `oms projects pin ID`. **Unpin project** restores normal order.

With terminal permission, choose **Projects → ＋ Add project** and enter an existing trusted directory **on the server**, such as `~/git/my-project`. Use its actual absolute path or `~/…`, not a symlink. Inside Git, enter the main checkout root. **Add & open Pi** registers that folder, then opens OMS there or connects to its existing Pi. It sends no prompt. The directory remains registered if startup fails; use **Open Pi** from its project page to try again. Registration does not create a directory, initialize Git, or restore archived projects. Only open folders you trust: Pi can load project settings and extensions.

With a control login, open a project and choose **Archive…** under **In the project list**.
Confirm to hide it from the overview and sidebar. This changes only the listing:
no files, sessions or history are deleted. In **Projects**, select **Archived too**,
open it, and choose **Restore to the list…** to bring it back.
The browser refuses to archive pinned projects or those with known active work,
open sessions, decisions or unfinished goals. This is a check, not a lock against
work starting later. Project names alone are never a reason to hide them.

## Remote jobs

**Jobs** shows up to 100 records. Work not known to have ended comes first (including uncertain
status), newest starts first. Ended jobs follow, most recently observed first. If there are more, the page says how many records
and unfinished jobs are outside the list. If the global list is truncated, choosing a configured
machine loads its own saved history (also up to 100), even if none of its jobs made the global list.
For removed machines only the matching records in the global list are available.
Search matches all entered words across the loaded jobs' name, command, known project name,
machine, job number, run ID, phase and reason. Labels such as `Slurm 5000`, `job 5000` and
`OMS run-id` also work. Filter by machine, unfinished work or ended work. Browser Back restores these
filters and **Compute & GPUs** for that visit. A link to `#/jobs/<machine>` keeps that scope across
reloads until you change the machine. The search stays in tab memory. When a focused job ends,
focus follows it or returns to the active filter. Opening job history does not start an SSH check.

## Computers in use

Overview shows for each computer how much of its processors, memory and GPUs is in use.
If refreshing this computer fails, the last readings stay visible with a warning. CPU and
memory are checked separately from the GPU, so one can be out of date while the other is current.

- **This computer** is read while the page is open; **Machines** shows the same row. Its processors count as in use by the programs
  that ran or waited in the last minute (the load). `GPU` says how busy a card is, `VRAM` how full
  its memory is. While the page is in view `nvidia-smi` is asked once a minute, for all pages
  together, and at most once in 15 minutes where it fails or there is no card.
- **A cluster** shows capacity allocated **or unavailable**, not job utilization. A node in several
  partitions counts once. Nothing is free of a node that is reserved, planned or powered down. The
  memory is unknown where Slurm does not share it out. The numbers of its login node are on the page
  of the machine. If its nodes could not be read, the row says why.
- **Any other machine** counts its load, its memory and the GPUs that are not free.

The measurement time on the meters and free GPU counts is independent of the last connection.
On **Machines**, each GPU model's free count is the highest reported across partitions, not a
sum or a guarantee that a single job can use that many cards. A visible control page checks enabled
machines over SSH every five minutes, even when the popover is closed. The first automatic check
is due after five minutes. The server skips machines already tried in the last five minutes,
including failed attempts from other tabs or devices. Hidden tabs start no new checks; a check
already in progress can finish. Read-only pages never initiate one. **Look at the machines now**
or **Refresh** starts a manual check immediately, subject to the usual one-minute facts cache.
Checks run one machine at a time and do not start jobs.

## Goals

Open the goal strip above a conversation's draft to read the objective, timing, turns and worker
limit. Long objectives scroll inside the strip. The bar counts verified criteria only; a turn count
is not a completion percentage. Paused goals keep their deadline. **Agents** opens the panel for
that conversation. Expanding a goal does not resume it or send a message.

The project page and Project panel list the last 20 goals OMS still has. Each row previews the
objective, any pause reason, the verification count or turns, timing and a failed last check.
Expand it to read the full objective, limits, progress notes and individual criteria. A criterion is
"verified" only where a run has shown it; what the model only says is marked as such. That is as OMS
last checked: the page checks nothing anew. To set, resume or end a goal, use Pi.

## Changes

"Changes" are those that turns of Pi and patches made in the files of the project and of its linked
worktrees, the last 50. One can be opened and read like a patch, with
[the same left out](#what-it-shows-and-what-not). Reading writes nothing: what is kept beyond its
time ends when Pi next lists it. Git keeps the text of a change for about two weeks. Opening
**Files & changes** also links checkpoints to replies when Pi recorded the exact entry ID. Line
totals are omitted for binary or incomplete counts. The overlap warning compares the first three
paths per recent change across sessions; it is neither a lock nor a complete conflict check.
**Recording session** opens the matching live conversation in this project, including its saved
split. This is not attribution for each edit or a guarantee that the same branch is still open.

With control access, **Check undo** on a complete, single-page text diff in the registered main
worktree runs a dry run. Review the paths and confirm **Undo change** to reverse it. Close sessions
and finish other work first; only a patch that was applied last, with nothing recorded since, can be
undone while they go on, as it was applied. OMS checks the project, both trees and conflicts again, records a
reverse checkpoint and does not commit. For linked worktrees, hidden, partial or binary diffs, use Pi.

## Fetched files

"Files" of a run on another machine lists what [came of it](machines.md#running-something-there) to this
computer, how each file was compared with the one there, and whether all that the project names has
come. The page fetches nothing itself: for a file that is only there it names the command.

"Preview" shows the first 64 KiB of a text, or the last of what the run printed, with keys that OMS
recognizes left out. **"Download" gives the file as it is, with any key in it.** Browsers can go on
with a download that broke off. What the run printed, and files whose names often hold keys, such as
`.env`, cannot be downloaded. A file that has changed since it came is neither shown nor given out,
and a download breaks off if it changes meanwhile.

A PNG, JPEG or WebP of up to 8 MiB and 40 million pixels is shown as a picture, whatever its name:
OMS goes by its first bytes. It is the file as it is, so what can be read in it is not left out.
Anything else, also an SVG or a GIF, is never shown as one. A PDF is opened by the browser itself, in
a tab of its own.

The same goes for the files of a project on this computer that a conversation or a report names, such
as `plots/loss.png`: up to 12 of a text are shown below it, and a click opens one. The page gets a
name for each that OMS made up, and never says a path. A file outside the project, also one that a
link in it leads to, one whose name often holds keys, and one that is not what its bytes should say
gets none, nor does any where OMS knows no project. A report of a run names files only if they are
here: not for one on another machine, nor for a patch that was not applied.

### HTML and CSV in the viewer

The viewer also opens molecular structures, JavaScript source and plain text.

In a registered project's conversation, click a report link in a Pi answer, for example
`[Overview](artifacts/overview.html)` or `[Rows](artifacts/results.csv)`.
Markdown files directly in the project's `docs/` also open here. For example,
`[Pi socket](docs/web.md#the-socket-of-a-pi-session)` scrolls to the matching heading.
Links inside the opened document stay text. The same file and access checks apply.
**Viewer** opens beside the conversation. Open up to six reports in tabs, expand the panel,
scroll wide tables sideways and close each file with its own **×**. Drag tabs or focus one and
press **Alt+Left/Right** to reorder it. **Left/Right** and **Home/End** move between document
names without switching; **Enter** opens the focused tab. Closing the selected document moves
to the next tab (or the previous one at the end). Pin a Markdown tab to keep it at the front;
unpin to close it. **Escape** restores an expanded Viewer before closing the panel, even after rotating to a narrow screen.
Switching tabs keeps the snapshot. Close and reopen the file to read it again. Closing the panel,
changing conversations or losing access clears the previews. The browser tab remembers only
Markdown receipt IDs, order, pins and scroll offsets, never the file contents.
On a phone, use **Tools → Resume viewer** in the same single conversation to reopen saved
Markdown tabs. On desktop, a restored panel opens them only when the initial conversation
contains every saved link. If some links are in older messages, scroll up to load them and
use **Conversation tools → Resume viewer**. Loading history alone never requests those files.
Choosing a new document starts a new set. Closing the panel forgets the saved set.

Reports belong to the **registered project**, not a shared host folder. Reading one requires a login with web terminal access
on that request, but does not start a shell. The server recognizes up to 12 links per answer.
A bare path such as `artifacts/summary.json` also gets a clickable file name. Press it to open
the panel. Markdown files let you switch between **Preview** and **Source**. **Download**
in the panel reads the current file again, which may differ from the open snapshot. A click or
restoring a previously open Markdown tab requests the report (`POST /api/v1/report` with a
server-issued ID, not a path).
Save it directly in `artifacts/` at the project root. There is no fallback to a host-wide
folder or the web server's working directory. It must be owned by this user, regular, with no
symlink or extra hard link. Use letters, digits, dots, hyphens and underscores in a non-hidden
name up to 200 bytes. Use `.html`, `.csv`, `.xyz`, `.mol`, `.sdf`, `.js`, or plain text
(`.md`, `.txt`, `.tsv`, `.json`, `.jsonl`, `.toml`, `.yaml`, `.yml`, `.py`, `.rs`, `.ts`,
`.css`, `.sql`, `.c`, `.cpp`, `.cu`, `.pdb`). Reports are UTF-8 up to 2 MiB for previews
and 32 MiB for downloads. ZIP-based files (`.zip`, `.npz`, `.xlsx`, `.docx`, `.pptx`) are
download-only; their contents aren't inspected. Don't share sensitive data. Do not run
untrusted downloads. No remote fetch, subdirectories or URL encoding. Old host-wide report
links are not followed. Project pictures and PDFs use the existing media permissions above:
a link like `[Chart](artifacts/run/chart.png)` opens the viewer from its title and also shows a
preview below the reply, sized to fit on a phone. Picture links can include subdirectories;
the browser uses the exact matched receipt, not a local file path. Tap the preview to enlarge it. On phones, tap the viewer image or
a chat photo for **Actual size** and **Fit** inside OMS. Opening the raw image URL in an
external app can trigger a `wrong_origin` refusal. PDFs open in a separate browser tab.

HTML is a static text and table preview in the site's style, not a live page. Scripts, external
resources, original styles, links and forms are not enabled. CSV uses the first row as headings;
quoted line breaks are supported and formulas stay text. Filter rows by literal substring. Select
one heading to sort ascending, descending, then return to file order. **Plot column** shows the
minimum, mean and maximum of finite decimal values in the filtered rows. Each dot is one numeric
value in the current row order; gaps are missing or non-numeric. These views do not edit the file.
Very large tables and deeply nested
reports may not fit the viewer's element limits.

**Molecules.** Try `[Water](artifacts/water.xyz)` with one XYZ frame (count,
comment, then `element x y z` in ångströms), or an MDL V2000 MOL or single SDF record.
Choose **Ball & stick**, **Sticks** or **Spheres**. Drag or use arrow keys to rotate, pinch,
scroll or press **+**/**−** to zoom and press **0** to reset. **Aa** toggles element labels;
the half-circle toggles the background. The formula counts atoms present in the file,
not implicit hydrogens. This shows geometry, not a chemical validation: XYZ single
bonds are estimated by distance for common elements only. V2000 uses explicit bonds; charges,
stereo markers and metadata aren't depicted. Flat coordinates stay flat. Maximum 256 KiB,
512 atoms and 1,024 bonds. No library or data is fetched from a third party.

**Proteins and crystal coordinates.** Link `artifacts/model.pdb` (also `.ent`),
`artifacts/model.mmcif` or `artifacts/cell.cif`. A connected protein backbone starts
in **Ribbon** or, for Cα-only coordinates, **Trace**. Other structures open as ball
and stick. PDB HELIX/SHEET and mmCIF secondary structure loops are used where supplied;
this viewer does not predict missing annotations. These previews select the first model
and primary sites (blank, A or 1) and infer bonds from distances, not connectivity
records. Original downloads retain all records. CIF supports a single data block with
one atom-site loop, Cartesian coordinates or fractional positions with six preceding
cell parameters. It does not generate symmetry mates or assemblies. Limits: 2 MiB,
100,000 lines, 12,000 sites and 36,000 inferred bonds; atom labels up to 512 sites.
Unsupported or malformed previews can still be downloaded within the usual limits.

The molecule tab loads the local 3Dmol.js 3.0.0 WebGL viewer only when needed. Without
WebGL it uses a simpler canvas projection with approximate occlusion and bond styles.
Closing or hiding a tab releases the renderer; switching tabs preserves the view.
`python3 scripts/vendor-3dmol.py FILE` rebuilds the viewer and license from the pinned
npm tarball. The changes remove automatic page scanning and string callbacks, limit the
exports and adjust shader lighting. See `ui/3dmol/LICENSE.txt` and `NOTICES.txt` under
`crates/oms-cli/src/web/` for redistribution notices.

**JavaScript.** `.js` opens as text. **Plot function** reads a limited numeric expression
such as `export default (x, t) => Math.sin(x * t);` with an adjustable `t`. It samples
−10 ≤ x ≤ 10 and shows −5 ≤ y ≤ 5. Use numbers, x, t, `+ - * /`, parentheses, `Math.PI`,
`Math.E` or one-argument `Math` functions (sin, cos, tan, abs, exp, log, log10, sqrt, floor,
ceil, round). Up to 2,048 characters and 160 tokens. This is a plotter, not a JavaScript
runtime: no imports, DOM, arbitrary code execution or script execution inside HTML.

## Notices

The inbox begins with what wants a decision: a patch that nobody has decided on, also one whose
check failed, a paused goal and a question of an agent. Only these are counted, beside "Inbox", at
each project and on the overview. What Pi itself asks is no item and is not counted; a line above the
items tells of it and leads to its conversation. What only failed within a day, or lost its connection, is one
group below, folded to its count if there is a decision. "Mark as seen" puts that aside, in this
browser and until it changes. **Show as new** reverses this. Focus follows the group after either
operation. A partial list retains off-page read markers within a 1,000-item budget; a storage
failure leaves the items in place. Patch review links open Changes directly, without approving
or applying anything. Choosing a project narrows this list. Browser Back restores the
project filter of that inbox visit. The sidebar opens all projects; the decision count on an overview
card opens that project only. Resolving its last item does not switch to another project. Select
**all** to widen the list. A partial inbox cannot confirm that there are no more decisions.
A partial patch is called
out even when the task has a title. Review it before attempting the work again. Accept records a
verdict but does not apply files. The separate Apply confirmation puts warnings before the file list.
What was applied links to [its change](#changes), to look at it or undo it as far as the page can.

At its end the inbox has a setting for notices of your desktop's browser, which are off at first:
decisions (as the inbox counts them), failures only, successful runs only, decisions plus
failures, or also every other end of a run. They come only while a page of OMS is
open, which can be hidden, and tell of what has changed since. Each is told once and says
the project and what to do, never a task or a path, as it can be read on a locked screen.
Nothing is sent to anybody for that page-only setting. Separately, **Conversation tools → Mobile
push** needs a terminal grant, the updated Pi extension and a browser supporting HTTPS Web Push
(on iOS, install the web app). On a phone **Settings → Notices** lists the five conversations read
last, says which one is on and moves the pushes to another with one press. A press on a push opens
that conversation. Which one it is stays in the browser. This sends empty notifications for a Pi turn ending or a question,
at most once every 30 seconds, to Google, Mozilla or Apple’s browser push service. The provider
sees timing, not chat contents. One session per browser, four devices per Pi, for up to eight hours
or until Pi reloads. The service worker does not cache pages. There is no delivery guarantee. Another option for a phone is
[pi-mobile](extensions.md), whose own notices, once you turn them on there, reach a locked phone,
encrypted, through its push service. They cover the conversation, not the runs: that a turn of Pi
of more than 20 seconds ended, or that Pi asks something, and none within 2 minutes after somebody typed
at a Pi terminal here. None is sent for a run of `oms run`, a job elsewhere that no Pi waits for, a
patch that waits or a login that is needed: for those look into the inbox.

## What it shows, and what not

- Projects are those of `oms projects list --all`, with the names, pins and places they have
  there; an archived one is shown on request. A new one appears within
  seconds, and a new name takes a minute or two.
- An agent whose core died is shown as orphaned; it is settled when Pi or the CLI next look.
- Other machines are shown as OMS last saw them, with the time. The page of one has
  what OMS keeps of it, your limits for jobs there, and what OMS started there. Opening a page
  does not itself connect. Control pages also run the five-minute checks described above. The
  page says when a machine last answered, and not that it is available. Jobs there are as old as `seen_at` says.
- **Machines** says of each when it last answered, what it is good for and what of a cluster is
  out of service. "Offline on Tailscale" is added where Tailscale said so after that answer. Those
  with `enabled = false`, or whose `until` is over, are folded below: OMS starts no work there, which
  says nothing about whether they are online. The page of a machine has the rest, also the saved
  word of Tailscale and its age, marked stale after 30 seconds. It is not a ping, SSH check or
  permission to run. Run `oms machines --discover` on the OMS host to update that reading.
  **Reload list** rereads the configuration and saved results only.
- **Jobs** lists first what has not ended, as far as OMS heard. One that waits or failed says why, as Slurm or OMS put it.
- **Usage** begins with runs, successes, failures, cancellations and tokens; **All numbers** shows the rest. Where some
  runs reported no tokens the sum is "at least", and where none did "unknown".
- Patches are shown with keys that OMS recognizes left out, and control characters by their
  number, such as `<U+001B>`; next to a key most of those are left out too. The patch itself is
  unchanged, and is applied with them. Of files whose names often hold keys, such as `.env`, only
  the names and the numbers of lines are shown. The page says so, also in the question before you
  apply the patch; `oms result ID --patch` prints their text. Of a long one "Show more" reads on.
  As long as something of it is not shown, the question before you apply it says so. Up to 200
  files can be chosen by name.
- An open page is told of changes, about a second later. For a run that has ended and is not
  among the 2,000 that changed last it can take ten. Without a page the server reads nothing.

## Limits

16 logins are kept, here and through Tailscale together: one more ends the oldest. 128 connections with a login, 24 open pages (a hidden one counts only if it is to give notices)
and 8 agents or conversations that are followed at once; more get "busy". Of connections without a login
the oldest ends when a 193rd comes, here and through Tailscale each. 4 actions are under way at
once and 30 begin within a minute, and 4 downloads run at once; pictures wait for their turn. A picture that is sent has up to 3 MiB. A worker's text report is cut after 256 KiB, and
of a patch the first 8 MiB can be read, 512 KiB at a time; `oms result ID` and
`oms result ID --patch` print all of it.

Its files are in `web/` of the [state directory](architecture.md#state), readable by you alone:
the logins, the code, where the server runs, the log of actions, and of [Today](#today) the last
answer (`today.json`) and the folder that its run works in (`today/`). The question is kept with its
run, as every task is, and holds the facts that were told. Besides these it writes by
itself only `projects.json` and `projects.lock` there, as `oms projects list` does when it finds
something new, with `--tailscale` at its start what Tailscale said (`cache/tailnet.json` and its lock), for the overview how the GPUs are used (`cache/local-gpu.json` and its lock), and nothing of a conversation but the attachments that you add to one; an action also changes the run it is for, a look what OMS keeps of the machine, and one that applies a patch the files
of its repository and the list of changes. To log out every browser, stop it and delete
`web/logins.json`.

## The socket of a Pi session

Each Pi with the OMS extension, in a terminal or in RPC mode, listens on `pi/PID.sock` in the
state directory of OMS, a private directory. Only programs of the same user can open it. `oms web`
opens no file of a conversation and starts no second agent. `oms_sessions` finds peers in the same working directory from their greetings. It can request
advisory file claims or deliver short peer mail, never the conversation or a user prompt.

Lines are JSON. On a connection Pi writes a **greeting** at once: its process, the conversation
that is open, its directory, what it does (`idle`, `working`, `asking` or `busy`), a number that
grows with each change, and the last messages from the web with what became of them. The web may
then write one **request**, Pi writes one **answer** and closes. No greeting means that nothing was
sent. `tests/fixtures/pi-chat.json` has one sample of each line and of each body over HTTP; the
tests of both sides read it.

During compaction the optional `compacting` field gives Pi's reason (`manual`, `threshold` or
`overflow`) without changing the turn state. A `talk` request with `context: true` asks for
`context.window` and `context.used` (null when unknown). A compaction summary carries
`tokens_before`; older and branch summaries still display without that field.

| Request | Does |
|---|---|
| `talk` | one page of the conversation, the answer that is being written, the tools at work; with `expand`, one long user message or compaction summary instead |
| `send` | gives the user's message to Pi, `now` (after the current step) or `after` (the turn) |
| `stop` | ends the turn with this number in this process and no other |
| `close`, `delete` | shut down this idle session with matching boot and turn, optionally retiring its Pi-managed file; terminal login only |
| `peer` | local Pi extension only, no HTTP route: list claims or deliver a message without starting a turn |
| `models`, `choose` | reads the eligible catalog on request, or changes this idle session if its boot, turn, model and effort still match |
| `answer` | answers only the outstanding OMS confirmation with that opaque ID, boot and turn |
| `tell` | gives a running worker of this session an instruction, once, as Pi's own tool does |
| `picture` | the picture with this number of an entry: a line with its size, then its bytes |

`send` may name pictures, which Pi reads from `web/pictures/`. The greeting says in `pictures`
whether the model sees any; a Pi without that field takes none.

A message has an id that the page makes. Pi keeps it with the message in the conversation, so the
same id is not delivered twice, also after Pi or the web was started again. If another Pi process
got the message first, Pi looks for the id in the file of the conversation too, and says `unknown`
if it cannot read that file. The id is not sent to a model.

Another extension of Pi can change the words of a message or drop its id. OMS then adds an entry
`oms-web` to the conversation, which no model gets and the terminal does not show: it names the entry
of the message, or says that nobody can. The same id sent again after a restart, or to another Pi, is
then `delivered` or `unknown`, and Pi does not get it again. Two gaps stay:

- Some are noted late: one that an extension took for itself when a page looks 10 to 60 seconds later
  or when Pi leaves the conversation, and a changed one that had waited in Pi's queue, or came after a
  typed prompt that was taken back, at the end of the turn. If Pi is killed before that, the same
  message sent again is given to Pi once more.
- One that only waited beside a changed one can be `unknown` until it arrives, and stays so if Pi quits
  before.

What became of a message:

| State | Means |
|---|---|
| `refused` | not taken, for the reason given |
| `handed` | Pi has it, and it is not in the conversation yet |
| `delivered`, `begun` | it is in the conversation; the model has begun to answer |
| `returned` | Pi put it back into the terminal's input line, and it is there |
| `lost` | it will not arrive: Pi went on to another conversation or could not store it |
| `unknown` | nobody can say, for example because another extension took or changed it; the page does not send it again by itself |

Every request names the conversation. If another one is open by then, Pi answers `elsewhere` and
does nothing. A request whose asker has gone before Pi read it is not carried out.

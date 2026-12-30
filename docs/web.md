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

## What Overview shows

First what waits for you, then how much is left in each plan: a card for each login, a line for
each of its windows, with the time until it resets. A card says when it was read once that is
over half an hour ago. These are saved observations, not a guarantee that a request will run. A
window that reset is unknown, not full. A reading without a reset expires after an hour. A login
that reports no usable limits is named without a fabricated balance.

Opening the page does not contact providers. `oms status` on the host asks the installed CLIs;
the page rereads saved data within a minute. The server uses the logins configured at startup.
Overview uses the latest saved plan or a newer recorded reading. **Usage** shows the recorded
changes over the selected period. The seven-day totals count ended worker runs, not the whole
Pi conversation. Cache reads are included in input, not added to it.

Under it stand the decisions, Today, the picture of what runs where, and the projects. The first
line also counts the conversations in which Pi asks you something or works. Beside
them stands how much of each computer is in use, and what is out of service there.

"What runs where" is made of the records that the page has anyway. Each project is a card with
what it does. A line leads from each to its place: Pi, the login of an agent or the commands of
this computer, or another machine. A solid line runs, a dashed one waits in a queue, a dotted one
failed. Pointing at one side shows its lines. On a phone there are no lines: each row names its
place, and only the places where something is wrong stand above. A job that failed stays for a day, until the project sends the next one there, or until you
mark it as seen in the inbox of this browser. Projects where something failed or waits for you
come first, the others and the places go by their names. At most 8 projects and 8 places are drawn,
and the others counted. Machines that are down or out of service are the last to be left out, and
are drawn also when nothing runs.

## Today

A press on "Today" asks one model once what to do next, over all projects. It proposes up to five
things in order: first what waits for a decision, then what is broken, then the next step of a
goal. An item opens the Pi conversation of its project with the proposed words in the box: of
several the one that asks you something, else one that is idle. Another item of that project takes
the place of words that you did not change. Where no Pi is open they wait on the page of the
project: open Pi with them, copy them, or put them aside. You check and send them: OMS sends and
starts nothing, and without a press asks nobody. Every login sees the last answer; to ask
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

A logout also removes from the browser what you wrote and did not send.

A login at `127.0.0.1` also empties the cache of the browser, of every site. A full one can hold the
login for a while. A login through Tailscale leaves the cache alone, as a phone would hold it too
long.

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
  To take a patch out again, ask Pi.
- look at another machine now, as `oms machines NAME` does: one connection with your SSH that
  reads what the machine has and starts nothing. What it said within the last minute is not asked
  for again. One that is switched off, or whose `until` is over, is refused, as is a second look
  while one runs. After 120 seconds it is given up.

A patch goes only where OMS knows the repository that it was made in: not into a clone at the
same path, also after you moved the original. A project that is new to OMS takes a few
seconds until then, and a new name or place a minute or two.

**Voice input** in a writable Pi conversation is optional. The arrow beside the microphone opens
voice settings: Korean (default) or English. Tap the microphone itself to listen at once. Your browser may send audio to its
speech recognition service; do not tap if that is unsuitable for the conversation. OMS does not
capture or store audio. Tap the microphone again to finish (automatic after one minute), review
the draft, then press **Send** yourself. **Cancel**, hiding the tab or leaving the conversation discards
unfinished dictation. The text you keep stays in this tab like any typed draft. This needs a secure
page (HTTPS or localhost). If the browser does not support it, try your keyboard's dictation instead.

The message box starts on one line and grows as you type. Drop files onto the box,
choose them with **+**, or paste pictures. Up to six attachments go with a message.
They upload to this host when added. Write what to do with them and press **Send** or
Enter to give them to Pi. Ctrl+Enter or Shift+Enter inserts a line break. Removing a chip takes it out of the draft, not off the host.

For a file other than a picture (up to 8 MiB), Pi gets the file name and a reference to the
private copy on this host, not the bytes in the prompt. It can use its tools to read the file.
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

On a desktop, use the button next to **OMS** to collapse the sidebar to icons or reopen it.
Drag its edge to resize it or double-click to reset. With the divider focused, the arrow keys,
Home and End change its width. Escape cancels a drag. This browser remembers the width and fold.

Switch conversations under their projects in the sidebar, or tap **Projects and sessions**
at the top left on a phone. The current session is highlighted. Open a folded list for idle
sessions or the project itself for all of them. If two Pi processes have the same conversation
open, their process numbers distinguish them in the list, but neither link chooses a process.

A conversation can be opened and read: what was said, which tools ran and the
beginning of what they printed, the answer that is being written, and why one broke off. The
newest 50 entries come first. Scroll toward the top for earlier messages. The page keeps your
place as they arrive, fetches one page at a time, and offers **Retry earlier messages** only on
failure. Long messages you write start folded to a preview. **Show more** opens a scrollable
copy; **Show less** folds it again. This does not change what you send. Beyond the first
32 KiB, opening a message reads just that entry from the same open Pi, up to 256 KiB. If it
cannot be read, the preview stays. Thinking and system messages are not shown. Replies show
up to 32 KiB and a tool's output up to 4 KiB.

Commands, reads and other steps between two things that were said stand on one line, "Ran 3
commands, read 2 files", which opens to all of them and says if one failed.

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
open in no Pi now can therefore not be read here: open it in a terminal first. A Pi that does not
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

While Pi works, the empty message box shows **Stop** instead of **Send**. Typing brings
**Send** back. Enter in the box never stops Pi. The arrow beside the button opens **Message
options**. Choose **After this step** (the default) to guide the current response, or **After
this response** to queue a follow-up. The send button then reads **Queue** until the turn ends. With a draft,
**Stop current response** in that menu stops Pi without sending or discarding your text.

**Questions.** With a control login, answer an OMS confirmation above the draft with **Yes**
or **No**. This covers notes, schedules and proposed replies to workers. Goal check commands
also require terminal access: choose **Review commands…** and read them before approving.
The first answer in Pi or the browser closes that question. This never sends the draft. If the
answer is uncertain, check Pi rather than trying again. Questions that cannot be shown in full,
payment, sign-in and other extensions' dialogs stay in the original terminal. For plain choices,
yes or no or a line of text, the page also links to pi-mobile where available.

## Commands and the side panel

The conversation header opens **Agents**, **Project** or **Terminal**. On a phone, tap
Agents to see all the tabs. On desktop, this browser remembers whether the panel is open and
which tab you chose **for each project**. Sessions in one project share that choice. Closing
it in another project leaves the first one alone. Restoring the Terminal tab does not launch
a program. On a phone, open the panel when you need it. Escape goes one step back.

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
Enter also runs an exact command. `/help` opens the list. In the main chat, Enter or Send
sends your message; Ctrl+Enter or Shift+Enter adds a new line. Enter used to finish composing
text does not send it. This does not change shell keys or the separate worker instruction box.
`/agents`, `/project`, `/terminal` and `/resources` open their panels. `/status`, `/projects`,
`/usage`, `/machines` and `/jobs` go to those pages. `/session` shows session info;
`/copy` copies the last complete reply in view, `/hotkeys` lists web keys.
These are web actions, not text sent to a model. For `/compact`, extension
commands or other Pi-only actions use Pi's original terminal. The chat never forwards unknown
`/` or `!` lines or injects keystrokes into a shell.

**Model & effort.** The header shows whether Pi is idle or working. Click the model beside the
input, or type `/model`. When Pi is idle, choose a subscription or local model and a supported
thinking level, then **Apply**. This changes this session, not the defaults or workers. The chip
shows what Pi reports, not a guess about what a provider served. On an older Pi extension,
use `/model` in the original terminal. After updating the extension, use `/reload` there when idle.

**Agents** shows the subagents of this conversation in this project, with active agents first
within each team. Each agent shows the provider and model, distinguishing the selected model
from the one the provider reports serving. A selection alone does not confirm what ran.
A dot means at least one appeared in the latest activity snapshot; without a
dot there may still be more. There are 50 runs per page, grouped by team within the page. A run
opens in the panel with its report, progress, changes and buttons; **Open as a page** gives it the
window. **Earlier** goes back; **Latest** returns to the newest page. This works for read-only
logins too. It lists OMS runs with a matching session ID, not unlabelled runs or work started
inside another app's own terminal.

Switch from **List** to **Board** for a swarm board of the same page. It groups cards by
status, including failed checks, keeps team and run IDs on each card and opens the same details.
Select a team or **Sent alone** to focus on its cards and stage counts. **All teams**
restores the whole page. The filter survives opening a card and going back. Success is an
execution status, not acceptance: an undecided patch needs attention and a failed check
still goes under **Failed**. Filtering neither requests more runs nor starts workers.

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
remembered for this project independently of the navigation width. You can also focus the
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
**Plans** (`/plans`) shows remaining subscription allowances, reset times and the week's recorded
worker use. In a narrow phone chat, tap **Computer** to find both buttons. Opening either
popover contacts no machine or provider. **Refresh** reloads saved readings. A control login
can also choose **Check live…**, review the enabled destinations and confirm an SSH check.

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

Click **Terminal** or enter `/terminal` to go straight to a shell. Switching back from another
tab keeps your selected shell. Reopening the panel connects to the first live shell for this
project and login, or starts one if there is none. Click **+** for another independent shell
and switch with the numbered tabs. Restoring the panel automatically after reload or navigation
only lists shells: it neither starts one nor reads a screen. Click **Terminal** to connect.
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
trailing line breaks and never adds Enter. If tmux cannot confirm bracketed paste mode
(including tmux 3.4), line breaks and tabs become spaces and a notice appears. Check the
line before pressing Enter. Other control characters and oversized pastes are refused, not
truncated. One paste takes up to **256 KiB** of UTF-8 text. It travels separately from keys
(4,096 bytes per batch). tmux adds paste delimiters when the program requests them. The
program itself may have a smaller input limit. For a specification where line breaks matter,
use a file or Pi chat if the terminal announces a conversion to spaces. **Expand**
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
After an uncertain delivery, read the screen before typing again; keys are never replayed.

The web binary embeds [xterm.js 6.0.0](https://github.com/xtermjs/xterm.js) (MIT) for keyboard,
IME and rendering, loaded only once a terminal opens. `python3 scripts/vendor-xterm.py FILE`
reproduces it from the pinned npm archive, using CSSOM instead of inline styles for the strict
content security policy. The browser does not fetch scripts or fonts from a CDN.

Closing the panel leaves the work running. Select the same shell in the same project and
login to resume it. Type `exit` at the shell prompt to remove its tab. Each shell uses a
separate tmux server, never one of your
existing sessions. Use `exit` or the CLI's quit command **before logging out**. The host can
still attach with the command shown in the panel; later logins cannot reclaim it from the web.
Up to 12 live terminals per web server. Shell history is not written to disk by default; the
programs you run may keep history. The web action log records neither input nor screen.

## Talking to Pi in pi-mobile

Where a session of Pi is open in a project and shares itself, the page of the project links to
pi-mobile. A conversation in which Pi asks something says also what is missing for that. The link
opens the list of all sessions that it shares, not one of them. OMS reads the port and `publicUrl` in pi-mobile's settings and looks
whether something listens there. With `--tailscale` it also asks Tailscale for pi-mobile's
address, once, when it starts.

## Where its files stand

"Details" at the top of the page of a project also shows the branch and commit of its directory and how many files are
changed, as Git says without changing or fetching anything, not even its index. It is read when you open the
page and once a minute, not at each change of a run. Of a directory that is gone, or holds another
repository now, nothing is said.

## Tidying the project list

The arrow by a project folds its sessions without closing them. Use **Collapse all**, **Expand all**
or **Current only** above the list. A folded row still shows activity or a pending decision. This
browser remembers the last 100 folded project IDs. Idle temporary and cache projects are under
**Temporary (N)**. To group favorites at the top, open a project and choose **Pin project**
under **Project list**, or `oms projects pin ID`. **Unpin project** restores normal order.

With a control login, open a project and choose **Archive** under **Project list**.
Confirm to hide it from the overview and sidebar. This changes only the listing:
no files, sessions or history are deleted. In **Projects**, select **Show archived
projects too**, open it, and choose **Restore to the list** to bring it back.
The browser refuses to archive pinned projects or those with known active work,
open sessions, decisions or unfinished goals. This is a check, not a lock against
work starting later. Project names alone are never a reason to hide them.

## Computers in use

Overview shows for each computer how much of its processors, memory and GPUs is in use.

- **This computer** is read while the page is open. Its processors count as in use by the programs
  that ran or waited in the last minute (the load). `GPU` says how busy a card is, `VRAM` how full
  its memory is. While the page is in view `nvidia-smi` is asked once a minute, for all pages
  together, and at most once in 15 minutes where it fails or there is no card.
- **A cluster** counts what jobs were given on all nodes that take jobs. A node in several
  partitions counts once. Nothing is free of a node that is reserved, planned or powered down. The
  memory is unknown where Slurm does not share it out. The numbers of its login node are on the page
  of the machine. If its nodes could not be read, the row says why.
- **Any other machine** counts its load, its memory and the GPUs that are not free.

The machines are shown as OMS last saw them, with the time: no page asks them by itself. A login that
may act can press **Look at the machines now**, which connects once to each of them, one after the
other. It goes on while you read another page, and stops at the first one that OMS refuses to look
at, such as while it looks at one already. After an update of OMS a cluster has no numbers until the
next look.

## Goals

The page of a project shows the goals set in it that OMS still has, the last 20: what is to be
reached, how many turns it took, what the last check said, and why one is paused. A criterion is
"verified" only where a run has shown it; what the model only says is marked as such. That is as OMS
last checked: the page checks nothing anew. To set, resume or end a goal, use Pi.

## Changes

"Changes" are those that turns of Pi and patches made in the files of the project and of its linked
worktrees, the last 50. One can be opened and read like a patch, with
[the same left out](#what-it-shows-and-what-not). Reading writes nothing: what is kept beyond its
time ends when Pi next lists it. Git keeps the text of a change for about two weeks. To take one
back, ask Pi.

## Experiments

The page of a project lists what [`oms bench`](machines.md#comparing-runs) measured in it: the
values, data, seed, commit, machine and GPU, and below "Details" the conditions, the command and, of a run on another
machine, how long each phase took. What was not recorded is `unknown`. A measurement that failed
or lacks one of its numbers is marked as such. The search finds names, runs, machines, commits, data
and seeds.

Choose a baseline and a candidate of one benchmark to compare them, or some of each with different
seeds and how many must match. OMS decides as `oms bench NAME --baseline … --candidate …` does: any
loss counts, and what was measured under other conditions "cannot be compared". A tolerance or a
target is only for the command. "Save as CSV" and "Save as JSON" hold all that is kept, at most the
last 1000 numbers. The numbers from before a project moved are not among them; the page then names
the command that shows them.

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
**Viewer** opens beside the conversation. Open up to six reports in tabs, expand the panel,
scroll wide tables sideways and close each file with its own **×**. Switching tabs keeps the
snapshot. Close and reopen the file to read it again. Closing the panel, changing conversations
or losing access clears the previews. They are not stored in browser storage or sent to Pi.

Reports belong to the **registered project**, not a shared host folder. Reading one requires a login with web terminal access
on that request, but does not start a shell. The server recognizes up to 12 links per answer.
A bare path such as `artifacts/summary.json` also gets a clickable file button. Press its
name for the right panel, or **↓** for a direct download, including on a phone. **Download**
in the panel reads the current file again, which may differ from the open snapshot. Only a
click requests the report (`POST /api/v1/report` with a server-issued ID, not a path).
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
click an artifact picture to enlarge it in the viewer, or a PDF for a separate browser tab.

HTML is a static text and table preview in the site's style, not a live page. Scripts, external
resources, original styles, links and forms are not enabled. CSV uses the first row as headings;
quoted line breaks are supported and formulas stay text. Very large tables and deeply nested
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
each project and on the overview. What only failed within a day, or lost its connection, is one
group below, folded to its count if there is a decision. "Mark as seen" puts that aside, in this
browser and until it changes. You can choose one project.

The inbox has a setting for notices of your desktop's browser, which are off at first:
decisions (as the inbox counts them), failures too, or also every other end of a run. They come only while a page of OMS is
open, which can be hidden, and tell of what has changed since. Each is told once and says
the project and what to do, never a task or a path, as it can be read on a locked screen.
Nothing is sent to anybody for it. A phone's browser stops a hidden page: there use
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
  connects to none and does not ask Tailscale: only "Look now" and stopping a run do. So the
  page says when a machine last answered, and not that it is available. Jobs there are as old as `seen_at` says.
- **Machines** says of each when it last answered, what it is good for and what of a cluster is
  out of service. "Offline on Tailscale" is added where Tailscale said so after that answer. Those
  with `enabled = false`, or whose `until` is over, are folded below: OMS starts no work there, which
  says nothing about whether they are online. The page of a machine has the rest, also the saved
  word of Tailscale and its age, marked stale after 30 seconds. It is not a ping, SSH check or
  permission to run. Run `oms machines --discover` on the OMS host to update that reading.
  **Reload list** rereads the configuration and saved results only.
- **Jobs** lists first what has not ended, as far as OMS heard. One that waits or failed says why, as Slurm or OMS put it.
- **Usage** on a phone begins with runs, failures and tokens; "All numbers" shows the rest. Where some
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

16 logins are kept, here and through Tailscale together: one more ends the oldest. 64 connections with a login, 24 open pages (a hidden one counts only if it is to give notices)
and 8 agents or conversations that are followed at once; more get "busy". Of connections without a login
the oldest ends when a 49th comes, here and through Tailscale each. 4 actions are under way at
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
is its one client: it opens no file of a conversation and starts no second agent.

Lines are JSON. On a connection Pi writes a **greeting** at once: its process, the conversation
that is open, its directory, what it does (`idle`, `working`, `asking` or `busy`), a number that
grows with each change, and the last messages from the web with what became of them. The web may
then write one **request**, Pi writes one **answer** and closes. No greeting means that nothing was
sent. `tests/fixtures/pi-chat.json` has one sample of each line and of each body over HTTP; the
tests of both sides read it.

| Request | Does |
|---|---|
| `talk` | one page of the conversation, the answer that is being written, the tools at work; with `expand`, one long user message instead |
| `send` | gives the user's message to Pi, `now` (after the current step) or `after` (the turn) |
| `stop` | ends the turn with this number in this process and no other |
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

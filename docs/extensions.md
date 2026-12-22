# Other Pi packages and tools

Looked at for OMS, with what was decided. Only the first two are offered by
`scripts/install.sh --with`; see the [README](../README.md#optional-pi-packages).

| Package | Decision | Why |
|---|---|---|
| `@ian-pascoe/pi-lsp` 0.15.6 | optional install (`lsp`) | starts no server until set up; adds ten tools, about 8,500 characters or 2,200 tokens, to every request; see [below](#language-servers-only-where-they-are-used) |
| `pi-mobile` 0.4.0 | optional install (`mobile`) | Pi on the phone; off until `/remote`, which starts `tailscale serve` and stays on for later sessions; also brings `/dictate` and `/voice` (OpenAI), whose answers to dialogs come from a model, so approve [paid runs](providers.md#paid-runs) by tap or in the terminal; one-user machines only |
| `pi-subagents` 0.91.0 | optional install (`subagents`) | [isolated local-only ask](providers.md#optional-isolated-pi-child), not a second set of delegation tools in the main session |
| `@howaboua/pi-unicode-charts` 0.1.7 | optional install (`charts`) | Pi 1.10+ renders fenced `chart` blocks in the terminal; adds a short UI prompt and no tools. Saved Markdown stays text. |
| `pi-lsp` (Conte777) | rejected | gives stale answers after files change outside Pi |
| `pi-lens` | rejected | downloads tools by itself; 28 MB |
| `pi-prs` | reference only | own poller that never stops; starts turns from comments of anybody |
| `pi-pr-status` | rejected | blocking calls every 30 s; pasted text with a crafted pull request address runs shell commands |
| `pi-github` | rejected | sends the GitHub token to any host named in an issue |
| `pi-ssh-remote` | rejected | takes over `bash`, which switches off background commands and output shortening; checkpoints and Git state stay local; repeats a command whose error text looks like a lost connection |
| `pi-better-ssh` | reference only | lets the model pass ssh options, which can run local commands |
| `pi-worktree-extension` | rejected for now | deletes ignored files, such as benchmark results, with the worktree; starts from origin, not the current commit |
| `pi-app` | reference only | pins Pi 1.7.0 |
| `openpi`, `pi-remote-control` (both packages) | rejected | do not show OMS questions, or weak pairing |
| SlurmTUI, Lazygit | external programs | use them beside OMS; nothing to integrate |

An extension that fails to load, or two that register one tool, stop all of Pi at its
start. `oms doctor --deep` shows that as `conflict` on the `Pi extensions` line.

## Language servers only where they are used

pi-lsp's own settings (`lsp` in Pi's `settings.json` or a trusted project's
`.pi/settings.json`) choose servers per project and per language, and start each
server only on first use. They do not hide its tools: with no server set up, each
request still carries them. Neither does Pi's `defaultTools` with `-lsp_hover` and
the like, which leaves tools alone that an extension switched on (tried with Pi 1.10.0).

So rather than `--with lsp`, which installs it for every project, install it in the
projects that have a language server, as a project package:

```bash
cd my-project
pi install -l npm:@ian-pascoe/pi-lsp@0.15.6   # writes .pi/settings.json
```

Pi loads project packages only after you trust the project. Requests in that project
then carry the ten tools and requests elsewhere carry none (measured: 2,231 more
tokens there, none in another project). Set its servers in the same file, under
`lsp`. For a single run anywhere, `pi --exclude-tools 'lsp_*'` leaves them out.

# Other Pi packages and tools

Looked at for OMS, with what was decided. Only the first two are offered by
`scripts/install.sh --with`; see the [README](../README.md#optional-pi-packages).

| Package | Decision | Why |
|---|---|---|
| `@ian-pascoe/pi-lsp` 0.15.6 | optional install (`lsp`) | starts no server until set up; adds about 7,000 characters of tool text to every session |
| `pi-mobile` 0.4.0 | optional install (`mobile`) | Pi on the phone; off until `/remote`, which starts `tailscale serve` and stays on for later sessions; also brings `/dictate` and `/voice` (OpenAI); one-user machines only |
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
start. `oms-v2 doctor --deep` shows that as `conflict` on the `Pi extensions` line.

# Other Pi packages and tools

`scripts/install.sh --with` offers the packages marked **optional install**;
see the [README](../README.md#optional-pi-packages).

| Package | Decision | Why |
|---|---|---|
| `@ian-pascoe/pi-lsp` 0.15.6 | optional install (`lsp`) | starts no server until set up; adds ten tools, about 8,500 characters or 2,200 tokens, to every request; see [below](#language-servers-only-where-they-are-used) |
| `pi-mobile` 0.4.0 | optional install (`mobile`) | Pi on the phone; off until `/remote`, which starts `tailscale serve` and stays on for later sessions; also brings `/dictate` and `/voice` (OpenAI), whose answers to dialogs come from a model, so approve [paid runs](providers.md#paid-runs) by tap or in the terminal; one-user machines only |
| `pi-subagents` 0.91.0 | not offered | its steering, resume and questions work only for Pi's own child sessions, not for the CLIs OMS runs |
| `@howaboua/pi-unicode-charts` 0.1.7 | optional install (`charts`) | Pi 1.10+ renders fenced `chart` blocks in the terminal; adds a short UI prompt and no tools. Saved Markdown stays text. |
| `pi-mcp-adapter` 7.0.1 | deferred | ordinary loading can disable Pi's own MCP in settings; keep native MCP |
| `pi-web-access` 0.49.0 | deferred | a search provider allowlist does not limit all page requests |
| `pi-lsp` (Conte777) | rejected | gives stale answers after files change outside Pi |
| `pi-lens` | rejected | downloads tools by itself; 28 MB |
| `pi-prs` | reference only | own poller that never stops; starts turns from comments of anybody |
| `pi-pr-status` | rejected | blocking calls every 30 s; pasted text with a crafted pull request address runs shell commands |
| `pi-github` | rejected | sends the GitHub token to any host named in an issue |
| `pi-ssh-remote` | rejected | takes over `bash`, which switches off background commands; checkpoints and Git state stay local; repeats a command whose error text looks like a lost connection |
| `pi-better-ssh` | reference only | lets the model pass ssh options, which can run local commands |
| `pi-worktree-extension` | rejected for now | deletes ignored files, such as benchmark results, with the worktree; starts from origin, not the current commit |
| `pi-app` | reference only | pins Pi 1.7.0 |
| `openpi`, `pi-remote-control` (both packages) | rejected | do not show OMS questions, or weak pairing |
| SlurmTUI, Lazygit | external programs | use them beside OMS; nothing to integrate |

An extension that fails to load, or two that register one tool, stop all of Pi at its
start. `oms doctor --deep` shows that as `conflict` on the `Pi extensions` line.

## Why MCP and web search are not installer options

`--with` and `--without` refuse `mcp` and `web` like any name they do not know.
One such name stops the whole command before Pi or npm starts, so nothing
beside it is installed, upgraded or removed either.

On Pi 1.10.0 the default adapter wrote `-builtin:mcp` to a disposable
profile. An explicit `createMcpAdapter({config})` instance answered a local
stdio echo without changing settings. On a cold profile the adapter's `lazy`
server started once for discovery and again for the call. `lazy-keep-alive`
used one connection. With a separate server registered by another extension,
we saw one initialization per server and one echo call. The adapter still
reads Pi's registered servers, so a supplied config alone is not an isolation
boundary or an OMS approval policy.

In a network-isolated test of the web package's stdio server, retrieval-only
mode and a SearXNG allowlist rejected other providers. Even with only
`web_search` enabled, `includeContent: true` triggered a DNS lookup for a
result's host. The same query without that flag did not. The lookup failed
in isolation; this was not a successful external fetch. Search-only use
would need to restrict arguments and destinations as well as tools. Neither
package is an OMS fallback for local-only work.

A copy you add yourself with `pi install` is yours: OMS neither replaces nor
removes it, and does not limit what its tools reach. `local-only` covers workers,
which load neither package, not the tools of your main session.

## Tool discovery

`oms_agents` and `oms_status` stay directly available. With Pi's native
`tool_search`, less frequent tools such as schedules and patch management
load on demand. The machine tool is hidden without configured machines.
[Measure the added context](evaluation.md#what-each-request-carries) before
changing exposure: a smaller request can still cost an extra round trip.

## Pi Code Mode

With Pi's built-in `codemode` enabled, the same read-only `oms_machines`
tool returns `machines`, `clusters` and the ordinary `text` to a script. For
example, to return two eligible candidates using the core's order, and
show every unresolved candidate separately, a script can use

```js
const { machines } = await tools.oms_machines({ gpus: 1 })
text(machines.filter(m => m.eligible === true).slice(0, 2))
text(machines.filter(m => m.eligible == null).map(m => [m.name, m.unknown]))
```

This selection is advisory. It grants no permission to submit or transfer files.
The built-in tool is optional. Ordinary Pi sessions still receive text.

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
# Without npm's install scripts, as the installer does it; writes .pi/settings.json.
NPM_CONFIG_IGNORE_SCRIPTS=true pi install -l npm:@ian-pascoe/pi-lsp@0.15.6
```

Pi loads project packages only after you trust the project. Requests in that project
then carry the ten tools and requests elsewhere carry none (measured: 2,231 more
tokens there, none in another project). Set its servers in the same file, under
`lsp`. For a single run anywhere, `pi --exclude-tools 'lsp_*'` leaves them out.

The context report groups npm tools by name and other sources by category (up to 24 groups,
excluding built-ins). It shows the active count over the registered count and
estimates the active schemas at four characters per token. This breakdown is
already in the total. It cannot measure startup time or assign ownership to
packages. Use `oms doctor --deep` for installation and conflicts.

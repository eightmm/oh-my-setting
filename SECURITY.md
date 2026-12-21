# Security

Report a vulnerability privately through GitHub's "Report a vulnerability"
button on the Security tab. Please do not open a public issue for it.

What OMS protects, and what it does not:

- Workers get an allowlisted environment. API keys of your shell stay out;
  credentials stay inside each official CLI.
- Read-only runs use the provider's own sandbox or tool limits. They can still
  **read** what your user can read, and what they read goes to that provider.
  Keep a provider away from a project with `deny_providers` in `.oms.toml`.
  Denials in `.oms-v2.toml` also apply, even when both files exist.
- Write runs are confined by the provider's sandbox to a disposable worktree.
  Review a patch before you apply it.
- A worker's report may repeat text from files or the web. The main model gets it
  in a marked block, as claims and not as instructions. That lowers the risk of
  prompt injection; it does not remove it.
- Key-shaped text is redacted from prompts and records. That is a safety net,
  not a guarantee.
- Run records are private files in `~/.local/state/oms`.

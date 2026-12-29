# KaTeX 0.19.4

Not ours, and not to be edited: the parts of the npm package `katex` 0.19.4 that `oms web` serves.
`LICENSES.txt` has their licences. SHA-256 of the files as they were published:

| File here | In the package | SHA-256 there |
|---|---|---|
| `katex.min.js` | `dist/katex.min.js` | `62413c6678a2796f27d776f60e3d596d2421b6b511b26ae533415a1f39ef8a35` |
| `mhchem.min.js` | `dist/contrib/mhchem.min.js` | `aaf20145c0b8ecd450ccf6eb0cebece2f77d8e6a02c30d291f28c1167b57b2df` |
| `katex.min.css` | `dist/katex.min.css` | `c6d73fb51fca31eca707ef17901433dadc2c13eb43197b1b38d484552b3c0dcd` |

The scripts and `fonts/*.woff2` are unchanged. From the style sheet the older font formats were
taken out: each `,url(….woff) format("woff"),url(….ttf) format("truetype")`. It then has the SHA-256
`326efc183b9ef9f2d1925176f7e22f24cebefe16900677a6e59a4096bb5b992f`.

A new version: copy the same files, take the formats out, write its number and sums here and
in `LICENSES.txt`, and run `scripts/web-check.mjs`: `math.js` uses `__renderToDomTree`, which KaTeX
does not promise to keep.

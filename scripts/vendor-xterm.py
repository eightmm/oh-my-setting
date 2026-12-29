"""Rebuild the offline browser assets from the pinned MIT-licensed npm tarball, without running it."""
import base64
import hashlib
import sys
import tarfile
from pathlib import Path

# https://registry.npmjs.org/@xterm/xterm/-/xterm-6.0.0.tgz
integrity = 'TQwDdQGtwwDt+2cgKDLn0IRaSxYu1tSUjgKarSDkUM0ZNiSRXFpjxEsvc/Zgc5kq5omJ+V0a8/kIM2WD3sMOYg=='
folder = Path(__file__).resolve().parents[1] / 'crates/oms-cli/src/web/ui/xterm'
archive = Path(sys.argv[1])
if base64.b64encode(hashlib.sha512(archive.read_bytes()).digest()).decode() != integrity:
    sys.exit('expected the @xterm/xterm 6.0.0 tarball')
folder.mkdir(exist_ok=True)
with tarfile.open(archive, 'r:gz') as source:
    for path in ['LICENSE', 'css/xterm.css', 'lib/xterm.mjs']:
        body = source.extractfile('package/' + path).read()
        if path.endswith('.mjs'):
            # CSP forbids style text and style attributes. Use CSSOM for xterm's own rules
            # and cell colours instead of allowing arbitrary inline styles across the app.
            text = body.decode().split('//# sourceMappingURL=')[0]
            for key, doc, parent in [('_styleElement', 'n.mainDocument', 'i'),
                                     ('_dimensionsStyleElement', 'this._document', 'this._screenElement'),
                                     ('_themeStyleElement', 'this._document', 'this._screenElement')]:
                old = f'this.{key}={doc}.createElement("style"),{parent}.appendChild(this.{key})'
                if text.count(old) != 1:
                    sys.exit(f'unexpected stylesheet: {key}')
                text = text.replace(old, f'this.{key}=omsSheet({doc})')
            old = 't.setAttribute("style",`${t.getAttribute("style")||""}${e};`)'
            if text.count(old) != 1:
                sys.exit('unexpected cell style')
            text = text.replace(old, 't.style.cssText+=`;${e};`')
            body = (text + '''
function omsSheet(doc) {
  const sheet = new CSSStyleSheet();
  doc.adoptedStyleSheets.push(sheet);
  return {
    set textContent(text) { sheet.replaceSync(text); },
    remove() { doc.adoptedStyleSheets = doc.adoptedStyleSheets.filter(s => s !== sheet); }
  };
}
''').encode()
        (folder / Path(path).name).write_bytes(body)

"""Extract the pinned browser build, without npm install or package scripts."""
import base64
import hashlib
from pathlib import Path
import sys
import tarfile

# https://registry.npmjs.org/3dmol/-/3dmol-3.0.0.tgz
archive = Path(sys.argv[1])
integrity = 'GP7Q9w3zLe+MQh9M5uHWGpz8sTp23g9G0f+bCMGCchzy5/4TgjRMY7du+XWYYSNzu9YCJ1jUFJZYIM6ja0/c0Q=='
if base64.b64encode(hashlib.sha512(archive.read_bytes()).digest()).decode() != integrity:
    sys.exit('expected the 3dmol 3.0.0 npm tarball')
folder = Path(__file__).resolve().parents[1] / 'crates/oms-cli/src/web/ui/3dmol'
folder.mkdir(exist_ok=True)
with tarfile.open(archive, 'r:gz') as source:
    license_text = source.extractfile('package/LICENSE').read().decode()
    code = source.extractfile('package/build/3Dmol.es6-min.js').read().decode()
# The built-in imposter shaders are pure diffuse with a black terminator. Apply
# the same soft key, fill and satin highlights to cylinders and spheres.
finish = ('color *= 0.34 + 0.66 * max(dot(norm, normalize(vec3(-0.38,0.56,0.83))), 0.0);'
          'color += vec3(0.28) * pow(max(dot(norm,normalize(vec3(-0.24,0.34,1.0))),0.0), 48.0);'
          'color += vec3(0.10,0.14,0.18) * pow(1.0-clamp(norm.z,0.0,1.0), 3.0);')
# No page scanning, document hooks or string callbacks. Only the viewer is exposed.
for old, new in [
    ('document.onreadystatechange=()=>{"complete"===document.readyState&&autoload()};', ''),
    ('eval("("+callback+")")', 'null'),
    ('vec3 color = vLight*vColor;', 'vec3 color = vColor;' + finish),
    ('color *= light;', finish),
]:
    if code.count(old) != 1:
        sys.exit('unexpected 3Dmol build')
    code = code.replace(old, new)
code, marker, _ = code.partition('export{CAP,CONTEXTS_PER_VIEWPORT,GLDraw,GLModel,GLShape,GLViewer,')
if not marker or 'eval(' in code:
    sys.exit('unexpected viewer export')
(folder / 'viewer.mjs').write_text(code + 'export{GLViewer};\n')
(folder / 'LICENSE.txt').write_text('\n'.join(line.rstrip() for line in license_text.splitlines()).strip() + '\n')

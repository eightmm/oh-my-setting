// Artifact readers; run with: node --test tests/structure.mjs
import assert from "node:assert/strict";
import { test } from "node:test";

import { structure } from "../crates/oms-cli/src/web/ui/structure.js";
import { formula } from "../crates/oms-cli/src/web/ui/plot.js";

const fn = (body) => formula(`export default (x, t) => ${body};`);
test("the numeric plotter respects precedence, parentheses and t", () => {
  assert.equal(fn("-x + 3 * (t + .5) / 2")(2, 1.5), 1);
  assert.equal(fn("Math.sin(Math.PI / 2) + Math.sqrt(t) + 1e-2")(0, 4), 3.01);
});
test("scripts, extra statements, property traversal and oversized expressions are not formulas", () => {
  for (const code of ["x; alert(1)", "window", "fetch('/probe')", "import('x')", "({}).constructor", "Math.constructor(x)",
    "Math.random()", "x => x", "++x", "x +", "", "1e309", "- ".repeat(180) + "x", " ".repeat(2050) + "x"]) assert.throws(() => fn(code));
});

const water = "3\nwater\nO 0 0 0\nH 0.9572 0 0\nH -0.24 0.9266 0\n";

const at = (x, element = "C") =>
  [x, 0, 0].map((v) => v.toFixed(4).padStart(10)).join("") + ` ${element.padEnd(3)} 0  0`;
const bond = (a, b, order) => [a, b, order].map((v) => String(v).padStart(3)).join("") + "  0";
const counts = (atoms, bonds) => `${String(atoms).padStart(3)}${String(bonds).padStart(3)}  0  0  0  0  0  0  0  0999 V2000`;
const mol = (atoms, bonds, tail = ["M  END"]) =>
  ["name", "", "", counts(atoms.length, bonds.length), ...atoms, ...bonds, ...tail].join("\n") + "\n";
const ring = Array.from({ length: 6 }, (_, i) => at(i * 1.4));
const aromatic = ring.map((_, i) => bond(i + 1, ((i + 1) % 6) + 1, 4));
const pair = (bonds, tail) => mol([at(0), at(1.5)], bonds, tail);
const bad = (kind, text, why) => assert.throws(() => structure(kind, text), why);

test("H2O from XYZ has two inferred single bonds", () => {
  const got = structure("xyz", water.replaceAll("\n", "\r\n"));
  assert.deepEqual(got.atoms[1], { element: "H", x: 0.9572, y: 0, z: 0 });
  assert.deepEqual(got.bonds, [[0, 1, 1], [0, 2, 1]]);
  assert.equal(got.inferred, true);
});

test("no bonds are guessed for metals or for overlapping or distant atoms", () => {
  for (const body of ["Na 0 0 0\nCl 2 0 0", "C 0 0 0\nC 0 0 0", "C 0 0 0\nC 3 0 0"]) {
    assert.deepEqual(structure("xyz", `2\n\n${body}`).bonds, []);
  }
});

test("PDB selects the first model and primary sites; CIF loops honor quotes and line breaks", () => {
  const pdb = `MODEL        1
ATOM      1  CA  GLY A   1      -1.000   0.000   0.000  1.00  0.00           C
ATOM      2  CA BGLY A   1       0.000   0.000   0.000  1.00  0.00           C
ATOM      3  CA  GLY A   2       2.800   0.000   0.000  1.00  0.00           C
ENDMDL
MODEL        2
ATOM      4  CA  GLY A   3       6.600   0.000   0.000  1.00  0.00           C`;
  const got = structure("pdb", pdb);
  assert.equal(got.atoms.length, 2);
  assert.ok(got.protein && got.trace && got.skipped && got.chains === 1);
  const cif = `data_test
_entry.note
;comment
loop_
;
loop_
_atom_site.type_symbol
_atom_site.label_atom_id
_atom_site.label_comp_id
_atom_site.label_asym_id
_atom_site.label_seq_id
_atom_site.Cartn_x
_atom_site.Cartn_y
_atom_site.Cartn_z
_atom_site.pdbx_PDB_model_num
C 'CA' GLY A 1 -1 0 0 1 # first
C CA GLY A 2 2.8
0 0 1
C CA GLY A 3 6.6 0 0 2`;
  assert.deepEqual(structure("cif", cif), got);
  bad("cif", cif + "\nC", /incomplete/);
  bad("cif", cif.replace("2.8", "NaN"), /coordinate/);
  bad("cif", cif.replace("'CA'", "'CA"), /unclosed/);
  bad("pdb", pdb.replace("-1.000", "   NaN"), /number/);
});

test("fractional CIF needs a valid unit cell and is not expanded", () => {
  const cell = `data_cell
_cell_length_a 5.00(2)
_cell_length_b 5
_cell_length_c 6
_cell_angle_alpha 90
_cell_angle_beta 90
_cell_angle_gamma 60
loop_
_atom_site_label
_atom_site_fract_x
_atom_site_fract_y
_atom_site_fract_z
C1 0.2 0.4 0.25`;
  const {atoms} = structure("cif", cell);
  assert.equal(atoms.length, 1);
  assert.ok(Math.abs(atoms[0].x-2) < 1e-8 && Math.abs(atoms[0].y-Math.sqrt(3)) < 1e-8 && atoms[0].z === 1.5);
  bad("cif", cell.replace("gamma 60", "gamma 0"), /cell/);
  bad("cif", cell + "\ndata_other", /Multiple/);
  bad("cif", cell + "\n" + "C1 0 0 0\n".repeat(12000), /too many atoms/);
});

test("aromatic V2000 keeps its explicit bonds, in mol and single SDF", () => {
  const got = structure("mol", mol(ring, aromatic, ["M  CHG  1   1   1", "M  END"]));
  assert.equal(got.atoms.length, 6);
  assert.deepEqual(got.bonds[5], [5, 0, 4]);
  assert.equal(got.inferred, false);
  const sdf = mol(ring, aromatic) + "> <id>\n7\nmore\n\n$$$$\n\n";
  assert.deepEqual(structure("sdf", sdf), got);
  assert.deepEqual(structure("mol", pair([])).bonds, []);
});

test("multiple records are rejected", () => {
  bad("xyz", water + water, /multiple XYZ/);
  const one = mol(ring, aromatic) + "$$$$\n";
  bad("sdf", one + one, /multiple SDF/);
  bad("sdf", mol(ring, aromatic) + mol(ring, aromatic) + "$$$$\n", /after M  END/);
  bad("mol", one, /after M  END/);
});

test("malformed or unsupported input is rejected", () => {
  bad("pdb", water, /coordinates/);
  bad("unknown", water, /kind/);
  bad("xyz", null, /string/);
  bad("xyz", "", /count/);
  bad("xyz", "3\n\nO 0 0 0", /truncated/);
  bad("xyz", "1\n\nXx 0 0 0", /element/);
  bad("xyz", "1\n\nc 0 0 0", /element/);
  bad("xyz", "1\n\nC 0 0", /expected/);
  bad("xyz", "1\n\nC 0 0 0 0.1", /expected/);
  for (const n of ["NaN", "Infinity", "1e999", "0x10", "1,5"]) bad("xyz", `1\n\nC ${n} 0 0`, /number/);
  bad("xyz", water + "junk", /extra data/);
  bad("mol", "name\n\n", /counts/);
  bad("mol", pair([]).replace("V2000", "V3000"), /V3000/);
  bad("mol", mol([at(0, "R#")], []), /element/);
  bad("mol", mol([at(0).slice(0, 20) + "           C"], []), /number/);
  bad("mol", pair([bond(1, 3, 1)]), /index/);
  bad("mol", pair([bond(0, 1, 1)]), /index/);
  bad("mol", pair([bond(1, 1, 1)]), /index/);
  bad("mol", pair([bond(1, 2, 5)]), /order/);
  bad("mol", pair([bond(1, 2, 1), bond(2, 1, 2)]), /repeated/);
  bad("mol", pair(["  1  x  1"]), /bond line/);
  bad("mol", pair([], []), /M  END|property/);
  bad("mol", pair([], ["A    1", "Ph", "M  END"]), /property/);
  bad("sdf", pair([]), /\$\$\$\$/);
});

test("bounds on size, counts and coordinates", () => {
  const xyz = (atoms) => `${atoms.length}\n\n${atoms.join("\n")}`;
  const apart = (n) => Array.from({ length: n }, (_, i) => `C ${i * 5} 0 0`);
  assert.equal(structure("xyz", xyz(apart(512))).atoms.length, 512);
  bad("xyz", xyz(apart(513)), /too many atoms/);
  bad("xyz", "0\n\n", /no atoms/);
  assert.equal(structure("xyz", "1\n\nC 100000 -1e5 0").atoms[0].y, -100000);
  bad("xyz", "1\n\nC 100000.1 0 0", /beyond/);
  bad("mol", mol([at(0)], []).replace("    0.0000", "100000.001"), /beyond/);
  bad("mol", mol([at(0)], []).replace("  1  0", "513  0"), /too many atoms/);
  bad("mol", pair([]).replace("  2  0", "  2999"), /truncated/);
  bad("xyz", "x".repeat(256 * 1024 + 1), /too large/);
  bad("xyz", water.replace("water", "물".repeat(90_000)), /too large/);
  // Packed atoms give more guessed bonds than the limit.
  const packed = Array.from({ length: 64 }, (_, i) => `C ${(i % 4) * 0.5} ${((i >> 2) % 4) * 0.5} ${(i >> 4) * 0.5}`);
  bad("xyz", xyz(packed), /too many bonds/);
});

// Geometry only. No file-supplied scripts, URLs or crystallographic expansion.
import { coordinates } from "./coordinates.js";
import { tr } from "./desk.js";
const MAX_TEXT = 256 * 1024;
const MAX_ATOMS = 512;
const MAX_BONDS = 1024;
const MAX_COORDINATE = 100000;

const ELEMENTS = new Set(("H He Li Be B C N O F Ne Na Mg Al Si P S Cl Ar K Ca Sc Ti V Cr Mn Fe Co Ni Cu Zn " +
  "Ga Ge As Se Br Kr Rb Sr Y Zr Nb Mo Tc Ru Rh Pd Ag Cd In Sn Sb Te I Xe Cs Ba La Ce Pr Nd Pm Sm Eu Gd " +
  "Tb Dy Ho Er Tm Yb Lu Hf Ta W Re Os Ir Pt Au Hg Tl Pb Bi Po At Rn Fr Ra Ac Th Pa U Np Pu Am Cm Bk Cf " +
  "Es Fm Md No Lr Rf Db Sg Bh Hs Mt Ds Rg Cn Nh Fl Mc Lv Ts Og").split(" "));

// Covalent radii in ångström. Elements not listed here, metals among them, get no guessed bonds.
const RADII = new Map(Object.entries({
  H: 0.31, B: 0.84, C: 0.76, N: 0.71, O: 0.66, F: 0.57, Si: 1.11, P: 1.07, S: 1.05, Cl: 1.02, Br: 1.2, I: 1.39,
}));
const SLACK = 0.25;
const CLOSEST = 0.4;

const fail = (why) => { throw new Error(why); };

function number(text, line) {
  const value = /^[+-]?(\d+(\.\d*)?|\.\d+)([eE][+-]?\d+)?$/.test(text) ? Number(text) : NaN;
  if (!Number.isFinite(value)) fail(`line ${line}: missing or malformed number`);
  if (Math.abs(value) > MAX_COORDINATE) fail(`line ${line}: coordinate beyond ±${MAX_COORDINATE}`);
  return value;
}

function atom(element, coordinates, line) {
  if (!ELEMENTS.has(element)) fail(`line ${line}: unsupported element symbol`);
  const [x, y, z] = coordinates.map((text) => number(text, line));
  return { element, x, y, z };
}

function count(text, least, most, what) {
  if (!/^\d+$/.test(text)) fail(`malformed ${what} count`);
  const value = Number(text);
  if (value < least) fail(`no ${what}s`);
  if (value > most) fail(tr(`too many ${what}s (at most ${most})`, `${what === "atom" ? "원자가" : "결합이"} 너무 많습니다(최대 ${most}개)`));
  return value;
}

function xyz(lines) {
  const size = count(lines[0].trim(), 1, MAX_ATOMS, "atom");
  if (lines.length < size + 2) fail("truncated XYZ: fewer atom lines than the count");
  const atoms = lines.slice(2, size + 2).map((text, i) => {
    const fields = text.trim().split(/\s+/);
    if (fields.length !== 4) fail(`line ${i + 3}: expected element x y z`);
    return atom(fields[0], fields.slice(1), i + 3);
  });
  const rest = lines.slice(size + 2).find((text) => text.trim());
  if (rest !== undefined) {
    fail(/^\s*\d+\s*$/.test(rest) ? "multiple XYZ records are not supported" : "extra data after the last atom");
  }
  return { atoms, bonds: near(atoms), inferred: true };
}

// A drawing aid from distances alone: every guessed bond is single.
function near(atoms, max = MAX_BONDS) {
  const bonds = [], grid = new Map();
  const size = Math.max(...RADII.values()) * 2 + SLACK;
  for (let i = 0; i < atoms.length; i++) {
    const a = atoms[i], radius = RADII.get(a.element);
    if (!radius) continue;
    const [x, y, z] = [a.x, a.y, a.z].map((v) => Math.floor(v / size));
    for (let u = x-1; u <= x+1; u++) for (let v = y-1; v <= y+1; v++) for (let w = z-1; w <= z+1; w++) {
      const cell = grid.get(`${u},${v},${w}`);
      if (!cell) continue;
      for (const j of cell) {
        const b = atoms[j], limit = radius + RADII.get(b.element) + SLACK;
        const squared = (a.x-b.x)**2 + (a.y-b.y)**2 + (a.z-b.z)**2;
        if (squared >= CLOSEST**2 && squared <= limit**2) {
          if (bonds.length === max) fail(tr(`too many bonds (at most ${max})`, `결합이 너무 많습니다(최대 ${max}개)`));
          bonds.push([j, i, 1]);
        }
      }
    }
    const key = `${x},${y},${z}`, bucket = grid.get(key) || [];
    if (bucket.length >= 96) fail("too many atoms in one grid cell");
    bucket.push(i); grid.set(key, bucket);
  }
  return bonds;
}

// V2000 is read by its fixed columns, as neighbouring fields may touch.
function v2000(lines, sdf) {
  const counts = lines[3] ?? fail("truncated mol: no counts line");
  const version = counts.slice(33, 39).trim();
  if (version !== "V2000") fail(version === "V3000" ? "V3000 is not supported" : "not a V2000 counts line");
  const field = (text, from) => text.slice(from, from + 3).trim();
  const size = count(field(counts, 0), 1, MAX_ATOMS, "atom");
  const links = count(field(counts, 3), 0, MAX_BONDS, "bond");
  if (!["", "0"].includes(field(counts, 6))) fail("atom lists are not supported");
  let at = 4 + size + links;
  if (lines.length < at) fail("truncated mol: fewer atom or bond lines than the counts");

  const atoms = lines.slice(4, 4 + size).map((text, i) => {
    const line = i + 5;
    if (text[30] !== " ") fail(`line ${line}: malformed atom line`);
    return atom(field(text, 31), [0, 10, 20].map((from) => text.slice(from, from + 10).trim()), line);
  });
  const seen = new Set();
  const bonds = lines.slice(4 + size, at).map((text, i) => {
    const line = 5 + size + i;
    const [a, b, order] = [0, 3, 6].map((from) => {
      const value = field(text, from);
      return /^\d+$/.test(value) ? Number(value) : fail(`line ${line}: malformed bond line`);
    });
    if (a < 1 || b < 1 || a > size || b > size || a === b) fail(`line ${line}: bad atom index in bond`);
    if (order < 1 || order > 4) fail(`line ${line}: unsupported bond order`);
    const pair = a < b ? `${a} ${b}` : `${b} ${a}`;
    if (seen.has(pair)) fail(`line ${line}: repeated bond`);
    seen.add(pair);
    return [a - 1, b - 1, order];
  });

  // Charges, isotopes and the like do not move atoms, so "M  " properties are passed over.
  for (;; at++) {
    const text = lines[at] ?? fail("truncated mol: no M  END");
    if (text.trimEnd() === "M  END") break;
    if (!text.startsWith("M  ")) fail(`line ${at + 1}: unsupported or malformed property line`);
  }
  end(lines.slice(at + 1), sdf);
  return { atoms, bonds, inferred: false };
}

// After M  END: nothing in a mol file; data items and one closing $$$$ in an SDF.
function end(lines, sdf) {
  let at = 0;
  if (sdf) {
    let item = false;
    for (; at < lines.length && lines[at].trimEnd() !== "$$$$"; at++) {
      if (!lines[at].trim()) item = false;
      else if (lines[at].startsWith(">")) item = true;
      else if (!item) fail("unexpected data after M  END");
    }
    if (at++ === lines.length) fail("truncated SDF: no closing $$$$");
  }
  if (lines.slice(at).some((text) => text.trim())) {
    fail(sdf ? "multiple SDF records are not supported" : "extra data after M  END");
  }
}

export function structure(kind, text) {
  const large = kind === "pdb" || kind === "cif";
  if (!large && !["xyz", "mol", "sdf"].includes(kind)) fail("unsupported structure kind");
  if (typeof text !== "string") fail("structure text must be a string");
  const limit = large ? 2 * 1024 * 1024 : MAX_TEXT;
  if (text.length > limit || new TextEncoder().encode(text).length > limit) fail(tr("structure text is too large", "구조 파일이 너무 큽니다"));
  const lines = text.split(/\r\n|\r|\n/, 100001);
  if (lines.length > 100000) fail("too many lines in structure");
  if (large) return coordinates(kind, lines, atom, near);
  return kind === "xyz" ? xyz(lines) : v2000(lines, kind === "sdf");
}

// Read the deposited coordinates only. No assembly/symmetry expansion, file references
// or arbitrary data dictionaries reach the renderer. Preserve order within a chain.
import { tr } from "./desk.js";
const MAX = 12000;
const missing = (v) => !v || v === "." || v === "?";
const fail = (s) => { throw Error(s); };

export function coordinates(kind, lines, atom, near) {
  const atoms = [], chains = new Set(), ranges = [];
  let model, skipped = false, segment = 0;
  function add(el, xyz, row, name, resn, chain, seq, alt, group, id) {
    if (id !== undefined) {
      model ??= id;
      if (model !== id) { skipped = true; return; }
    }
    if (!missing(alt) && alt !== "A" && alt !== "1") { skipped = true; return; }
    if (atoms.length >= MAX) fail(tr(`too many atoms (at most ${MAX})`, `원자가 너무 많습니다(최대 ${MAX}개)`));
    if (missing(el)) fail(`line ${row}: missing element`);
    if (missing(chain)) chain = "";
    if (missing(resn)) resn = "";
    if (missing(name)) name = "";
    if ([name, resn, chain].some((v) => v.length > 16 || (v && !/^[a-zA-Z0-9_+'*.-]+$/.test(v)))) fail(`line ${row}: unsupported identifier`);
    const resi = /^-?\d{1,7}$/.test(seq) ? Number(seq) : 0;
    const hetflag = group !== "ATOM" || missing(seq);
    if (!hetflag) chains.add(chain);
    const element = el[0].toUpperCase() + el.slice(1).toLowerCase();
    atoms.push({ ...atom(element === "D" ? "H" : element, xyz, row), atom: name, resn, chain, resi, hetflag, reschain: segment, ss: "c" });
  }
  if (kind === "pdb") {
    let current;
    for (const [i, line] of lines.entries()) {
      const field = (a, b) => line.slice(a, b).trim();
      const tag = field(0, 6);
      if (tag === "END" || tag === "ENDMDL") { if (tag === "ENDMDL") skipped = true; break; }
      if (tag === "MODEL") current = field(10, 14);
      if (tag === "TER") segment++;
      if (tag === "HELIX") ranges.push([field(19,20), field(21,25), field(33,37), "h"]);
      if (tag === "SHEET") ranges.push([field(21,22), field(22,26), field(33,37), "s"]);
      if (tag !== "ATOM" && tag !== "HETATM") continue;
      const name = field(12,16);
      const el = field(76,78) || (line[12] === " " || tag === "ATOM" ? name.replace(/^\d/, "")[0] : name.match(/^[A-Za-z]{1,2}/)?.[0]);
      add(el, [field(30,38), field(38,46), field(46,54)], i+1, name, field(17,20), field(21,22), field(22,26), field(16,17), tag, current);
    }
  } else cif(lines, add, ranges);
  if (!atoms.length) fail(tr("No supported atom coordinates in this file.", "이 파일에 지원하는 원자 좌표가 없습니다."));
  if (ranges.length > 2048) fail("Too many secondary structure records.");
  const backbone = atoms.filter((a) => !a.hetflag && a.atom === "CA" && a.element === "C");
  const connected = backbone.some((a, i) => {
    const b = backbone[i+1];
    return b && a.chain === b.chain && a.reschain === b.reschain && Math.hypot(a.x-b.x,a.y-b.y,a.z-b.z) < 4.5;
  });
  if (connected) {
    for (const [chain, start, end, ss] of ranges) {
      if (!/^-?\d+$/.test(start) || !/^-?\d+$/.test(end)) continue;
      for (const a of backbone) if (a.chain === chain && a.resi >= +start && a.resi <= +end) a.ss = ss;
    }
  }
  const trace = connected && !atoms.some((a) => !a.hetflag && a.atom === "O");
  return { atoms, bonds: near(atoms, MAX * 3), inferred: true, protein: connected, trace, chains: chains.size, skipped };
}

// CIF 1.x: quoted fields, comments, semicolon text blocks, wrapped loop rows.
// Only coordinate, cell and ribbon fields are interpreted. Keep just one row in memory.
function* tokens(lines) {
  let block = false;
  for (const [i, line] of lines.entries()) {
    if (line.startsWith(";")) {
      if (!block) yield ["", i+1, false];
      block = !block; continue;
    }
    if (block) continue;
    const fields = /\S+/g;
    let m;
    while ((m = fields.exec(line))) {
      const first = m[0][0];
      if (first === "#") break;
      if (first !== '"' && first !== "'") { yield [m[0], i+1, true]; continue; }
      let end = m.index + 1;
      while (end < line.length && !(line[end] === first && (end+1 === line.length || /\s/.test(line[end+1])))) end++;
      if (end === line.length) fail(`line ${i+1}: unclosed CIF quote`);
      yield [line.slice(m.index+1, end), i+1, false]; fields.lastIndex = end+1;
    }
  }
  if (block) fail("Unclosed CIF text field.");
}

// Convert fractional cell coordinates to Cartesian ångströms, without wrapping.
function lattice(cell) {
  const values = ["length_a", "length_b", "length_c", "angle_alpha", "angle_beta", "angle_gamma"].map((key) => Number(cell.get("_cell_"+key)));
  const [a,b,c,alpha,beta,gamma] = values;
  const [ca,cb,cg] = [alpha,beta,gamma].map((v) => Math.cos(v*Math.PI/180));
  const sg = Math.sin(gamma*Math.PI/180), cy = (ca-cb*cg)/sg, cz = Math.sqrt(1-cb*cb-cy*cy);
  if (!values.every((v) => Number.isFinite(v) && v > 0) || Math.max(alpha,beta,gamma) >= 180 || !(cz > 1e-8)) fail("Missing or invalid CIF cell parameters.");
  return ([x,y,z]) => [a*x+b*cg*y+c*cb*z, b*sg*y+c*cy*z, c*cz*z].map(String);
}

function cif(lines, add, ranges) {
  const stream = tokens(lines), cell = new Map();
  const key = () => t?.[2] ? t[0].toLowerCase().replace(".", "_") : "";
  const next = () => { t = stream.next().value; };
  const control = () => /^(_|loop_$|stop_$|data_|save_|global_$)/.test(key());
  const value = (s) => s?.replace(/\(\d+\)(?=([eE][+-]?\d+)?$)/, "");
  let t = stream.next().value, blocks = 0, found = false;
  while (t) {
    const tag = key(); next();
    if (tag.startsWith("data_") && ++blocks > 1) fail(tr("Multiple CIF blocks are not supported.", "블록이 여러 개인 CIF는 지원하지 않습니다."));
    if (tag.startsWith("_")) {
      if (!t || control()) fail("Missing CIF value.");
      if (tag.startsWith("_cell_")) cell.set(tag, value(t[0]));
      next(); continue;
    }
    if (tag !== "loop_") continue;
    const fields = new Map();
    while (t && key().startsWith("_")) {
      if (fields.size >= 256 || fields.has(key())) fail("Invalid CIF loop columns.");
      fields.set(key(), fields.size); next();
    }
    if (!fields.size) fail("Missing CIF loop columns.");
    const site = fields.has("_atom_site_cartn_x") || fields.has("_atom_site_fract_x");
    const prefix = fields.has("_struct_conf_beg_label_seq_id") ? "_struct_conf_" : fields.has("_struct_sheet_range_beg_label_seq_id") ? "_struct_sheet_range_" : "";
    if (site && found) fail(tr("Multiple CIF coordinate loops.", "좌표 표가 여러 개인 CIF는 지원하지 않습니다."));
    if (site) found = true;
    const fractional = site && !fields.has("_atom_site_cartn_x");
    const convert = fractional ? lattice(cell) : null;
    const row = [];
    const get = (...names) => names.map((n) => row[fields.get((prefix || "_atom_site_")+n)]).find((v) => !missing(v));
    while (t && !control()) {
      const line = t[1];
      for (let i = 0; i < fields.size; i++) {
        if (!t || control()) fail(`line ${line}: incomplete CIF row`);
        row[i] = t[0]; next();
      }
      if (prefix) {
        if (prefix.includes("sheet") || get("conf_type_id")?.startsWith("HELX")) ranges.push([get("beg_label_asym_id", "beg_auth_asym_id"), get("beg_label_seq_id"), get("end_label_seq_id"), prefix.includes("sheet") ? "s" : "h"]);
      } else if (site) {
        const xyz = ["x","y","z"].map((k) => value(get((fractional ? "fract_" : "cartn_")+k)));
        if (xyz.some((v) => !v || !/^[+-]?(\d+(\.\d*)?|\.\d+)([eE][+-]?\d+)?$/.test(v))) fail(`line ${line}: invalid CIF coordinates`);
        const name = get("label_atom_id", "auth_atom_id", "label");
        const el = (get("type_symbol") || name)?.match(/^[A-Za-z]{1,2}/)?.[0];
        add(el, convert ? convert(xyz) : xyz, line, name, get("label_comp_id","auth_comp_id"), get("label_asym_id","auth_asym_id"),
          get("label_seq_id","auth_seq_id"), get("label_alt_id"), get("group_pdb") || "ATOM", get("pdbx_pdb_model_num"));
      }
    }
  }
}

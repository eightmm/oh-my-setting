// Code in what Pi and workers write: its language and a button above it, and a few colours. The
// colours tell comments, strings, numbers and words of the language apart and know no grammar.
import { h } from "./dom.js";
import { tell } from "./parts.js";
import { downloadText, tr } from "./desk.js";

/// More than this is shown in one colour.
const MOST = 20_000;

const HASH = "#.*";
const SLASH = "\\/\\/.*|\\/\\*[^]*?(?:\\*\\/|$)";
const QUOTED = `"(?:\\\\.|[^"\\\\\\n])*"?`;
const SINGLE = `'(?:\\\\.|[^'\\\\\\n])*'?`;
const NUMBER = "\\d(?:[eE][+-]\\d|[\\w.])*";
/// Comments, strings, numbers and words, in this order. Each takes what it began, also up to the end
/// of the text: none is tried twice from the same place.
const kind = (comment, string, words, { number = NUMBER, word = "[A-Za-z_]\\w*", key } = {}) => ({
  tokens: new RegExp(`(${comment})|(${string})|(${number})|(${word})`, "g"), words: new Set(words.split(" ")), key });

const C = "auto bool break case catch char class const constexpr continue default delete do double else enum extern false float for goto if inline int long namespace new nullptr operator private protected public return short signed sizeof static struct switch template this throw true try typedef typename union unsigned using virtual void volatile while";
const LANGUAGES = {
  python: kind(HASH, `[rbfuRBFU]{0,2}(?:"""[^]*?(?:"""|$)|'''[^]*?(?:'''|$)|${QUOTED}|${SINGLE})`,
    "False None True and as assert async await break case class continue def del elif else except finally for from global if import in is lambda match nonlocal not or pass raise return try while with yield"),
  // A word that is not a comment may hold a #, and a variable stands where others have a number.
  bash: kind("(?<![^\\s;(])#.*", `${QUOTED}|'[^'\\n]*'?`, "case do done elif else esac export fi for function if in local return set then until while",
    { number: `\\$\\{?\\w+|\\$[@*#?!$-]|${NUMBER}`, word: "[A-Za-z_][\\w-]*" }),
  rust: kind(SLASH, `b?${QUOTED}|'(?:\\\\.|[^'\\\\\\n])'`,
    "Self as async await break const continue crate dyn else enum extern false fn for if impl in let loop match mod move mut pub ref return self static struct super trait true type unsafe use where while"),
  js: kind(SLASH, `${QUOTED}|${SINGLE}|\`(?:\\\\[^]|[^\`\\\\])*\`?`,
    "as async await break case catch class const continue default delete do else export extends false finally for from function if import in instanceof interface let new null of return static super switch this throw true try type typeof undefined var void while yield"),
  json: kind(SLASH, QUOTED, "false null true", { key: /\s*:/y }),
  toml: kind(HASH, `"""[^]*?(?:"""|$)|${QUOTED}|${SINGLE}`, "false true", { word: "[A-Za-z_][\\w.-]*", key: /\s*=/y }),
  yaml: kind("(?<!\\S)#.*", `${QUOTED}|${SINGLE}`, "false null true", { word: "[A-Za-z_][\\w.-]*", key: /:(?!\S)/y }),
  c: kind(SLASH, `${QUOTED}|${SINGLE}`, C, { word: "#\\s{0,9}\\w+|[A-Za-z_]\\w*" }),
};
const NAMES = { py: "python", python3: "python", sh: "bash", shell: "bash", zsh: "bash", console: "bash", rs: "rust",
  javascript: "js", jsx: "js", mjs: "js", ts: "js", tsx: "js", typescript: "js", jsonc: "json", jsonl: "json", yml: "yaml", cpp: "c", "c++": "c", cc: "c", cxx: "c", h: "c", hpp: "c", cuda: "c", patch: "diff" };
const COLOURS = ["t-note", "t-text", "t-digit", "t-word"];
const own = (all, name) => (Object.hasOwn(all, name) ? all[name] : undefined);

function coloured(text, name) {
  if (text.length > MOST) return text;
  if (name === "diff") return text.split(/^/m).map((line) => {
    const colour = /^(?:\+\+\+|---|diff |index )/.test(line) ? "t-note" : { "+": "t-text", "-": "t-gone", "@": "t-digit" }[line[0]];
    return colour ? h("span", { class: colour }, line) : line;
  });
  const language = own(LANGUAGES, name);
  if (!language) return text;
  const out = [];
  let from = 0;
  for (const m of text.matchAll(language.tokens)) {
    let n = m.slice(1).findIndex((group) => group !== undefined);
    const end = m.index + m[0].length;
    if (language.key && n % 2) {
      language.key.lastIndex = end;
      if (language.key.test(text)) n = 4;
    }
    if (n === 3 && !language.words.has(m[0]) && m[0][0] !== "#") continue;
    out.push(text.slice(from, m.index), h("span", { class: COLOURS[n] ?? "t-word" }, m[0]));
    from = end;
  }
  return [...out, text.slice(from)];
}

async function copy(button, text) {
  let said = tr("Copied", "복사됨");
  try { await navigator.clipboard.writeText(text); } catch { said = tr("Not copied", "복사 실패"); }
  button.textContent = said;
  tell(`${said}.`);
  setTimeout(() => { button.textContent = tr("Copy"); }, 2000);
}

/// A block of code. `language` is as the author named it, and may be anything.
export function listing(text, language) {
  const name = language.toLowerCase();
  const pre = h("pre", { tabindex: "0" }, coloured(text, own(NAMES, name) ?? name));
  const lines = text.split("\n").length;
  const ext = /^(py|rs|ts|js|css|json|toml|yaml|md|sql|diff|c|cpp|java|go)$/.test(name) ? name : "txt";
  return h("div.listing", null,
    h("div.bar", null, h("span", null, language.slice(0, 24)),
      h("button", { type: "button", title: tr("Collapse or expand code", "코드 접기 또는 펼치기"), "aria-expanded": "true", onclick: (e) => {
        pre.hidden = !pre.hidden;
        e.currentTarget.setAttribute("aria-expanded", String(!pre.hidden));
        e.currentTarget.textContent = pre.hidden ? tr(`Show ${lines} lines`, `${lines}줄 보기`) : tr("Fold", "접기");
      } }, tr("Fold", "접기")),
      lines > 1 && lines <= 2000 && h("button", { type: "button", title: tr("Line numbers", "줄 번호"), "aria-label": tr("Line numbers", "줄 번호"), "aria-pressed": "false", onclick: (e) => {
        const on = pre.classList.toggle("numbered");
        if (on) pre.setAttribute("data-lines", Array.from({ length: lines }, (_, i) => i + 1).join("\n"));
        e.currentTarget.setAttribute("aria-pressed", String(on));
      } }, "#"),
      h("button", { type: "button", title: tr("Download code", "코드 다운로드"), onclick: () => downloadText(`snippet.${ext}`, text) }, tr("Save")),
      h("button", { type: "button", "aria-label": `${tr("Copy this code", "코드 복사")}${language && `, ${language.slice(0, 24)}`}`, onclick: (e) => copy(e.currentTarget, text) }, tr("Copy"))),
    pre);
}

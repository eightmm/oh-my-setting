// Pictures and PDFs: those that a text names, those that a conversation holds, and those that
// the user adds to a message. A click opens one in a tab of its own.
import { count, h, short } from "./dom.js";
import { send } from "./api.js";

const BASE = "/api/v1";
/// The longest side of a picture that is sent. No model looks at more of it.
const SIDE = 2000;
/// From this size on a drawing is sent as a photo, and the most that the server takes.
const HEAVY = 1.5 * 1024 * 1024;
const LARGEST = 3 * 1024 * 1024;
/// Attachments of one message.
export const MOST = 6;
/// Files at the one line of some steps.
const FEW = 4;

const KINDS = { picture: "Picture", pdf: "PDF" };
export const mediaURL = (f) => `${BASE}/shown/${f.id}?at=${f.at}`;
const open = (href, ...body) => h("a", { href, target: "_blank", rel: "noopener" }, ...body);
const bytes = (n) => `${short(n)}B`;

/// A file by its name; one that no browser shows is saved.
export const chip = (f) => open(mediaURL(f), h("b", null, f.name), " ", h("span.quiet", null, `${KINDS[f.kind] ?? "File"}, ${bytes(f.size)}`));
export const chips = (files) => h("div.named", null, files.slice(0, FEW).map(chip), files.length > FEW && h("span.quiet", null, `and ${count(files.length - FEW)} more`));

const image = (src, alt, f) => open(src, h("img", { src, alt, loading: "lazy", width: f?.width, height: f?.height }));

/// What a text names: pictures to be seen, and the others by their names.
const save = (f) => h("a.save-file", { href: mediaURL(f), download: f.name, "aria-label": `Download ${f.name}` }, "Download");
export function named(files, preview) {
  if (!files?.length) return null;
  const pictures = files.filter((f) => f.kind === "picture");
  const others = files.filter((f) => f.kind !== "picture");
  return [
    pictures.length > 0 && h("div.pictures", null, pictures.map((f) => h("figure", null,
      preview && f.artifact ? h("button.open-picture", { type: "button", onclick: () => preview(f) }, h("img", { src: mediaURL(f), alt: f.name, loading: "lazy", width: f.width, height: f.height }))
        : image(mediaURL(f), `The picture ${f.name}`, f), h("figcaption", null, f.name, " ", save(f))))),
    others.length > 0 && h("div.named", null, others.map((f) => [chip(f), save(f)]))];
}

/// The pictures that an entry of a conversation holds.
export const held = (session, e) => h("div.pictures", null, Array.from({ length: Math.min(e.images, 2 * MOST) }, (_, n) =>
  h("figure", null, image(`${BASE}/sessions/${session}/picture?entry=${encodeURIComponent(e.id)}&n=${n}`, `Picture ${n + 1} of this message`))));

/// Those that wait in the box or were sent from it.
export const added = (pictures, away) => pictures?.length > 0 && h("div.added", null, pictures.map((p, n) =>
  h("figure", { "data-key": p.id },
    p.name ? h("figcaption.attached", null, h("b", { title: p.name }, p.name), h("span.quiet", null, bytes(p.size)))
      : image(`${BASE}/pictures/${p.id}`, `Picture ${n + 1} to send`, p),
    away && h("button", { type: "button", "aria-label": `Take ${p.name ? "file" : "picture"} ${n + 1} away`, onclick: (e) => away(p, e) }, "\u00d7"))));

/// Gives a picture of the user to OMS, drawn anew: smaller, and without the place where a phone took
/// it.
export async function give(file) {
  if (!file.type.startsWith("image/")) {
    const { name, size } = file;
    if (!size || size > 8 * 1024 * 1024) throw Error("Choose a non-empty file up to 8 MiB");
    if (!name.trim() || /[\\/\x00-\x1f\x7f]/.test(name) || new TextEncoder().encode(name).length > 255) throw Error("Choose a shorter, plain file name");
    const { id } = await send("/attachments", file.slice(0, size, "application/octet-stream"));
    if (!/^[a-f0-9]{32}\.bin$/.test(id)) throw Error("The file receipt could not be read");
    return { id, name, size };
  }
  let from;
  try { from = await createImageBitmap(file); } catch { throw new Error(`${file.name || "it"} is no picture that this browser can read`); }
  const by = Math.min(1, SIDE / Math.max(from.width, from.height));
  const to = document.createElement("canvas");
  [to.width, to.height] = [from.width, from.height].map((n) => Math.max(1, Math.round(n * by)));
  const pen = to.getContext("2d");
  const drawn = (type, quality) => new Promise((done, not) => to.toBlob((b) => (b ? done(b) : not(new Error("the browser could not draw it"))), type, quality));
  pen.drawImage(from, 0, 0, to.width, to.height);
  let out = file.type === "image/jpeg" ? null : await drawn("image/png");
  if (!out || out.size > HEAVY) {
    // A photo has no clear parts.
    pen.globalCompositeOperation = "destination-over";
    pen.fillStyle = "#fff";
    pen.fillRect(0, 0, to.width, to.height);
    for (const quality of [0.88, 0.7, 0.4]) {
      out = await drawn("image/jpeg", quality);
      if (out.size <= LARGEST) break;
    }
  }
  from.close();
  return send("/pictures", out);
}

// Pictures and PDFs: those that a text names, those that a conversation holds, and those that
// the user adds to a message. A click opens one in a tab of its own.
import { count, h, short } from "./dom.js";
import { send } from "./api.js";
import { sheet, tool, tr } from "./desk.js";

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

const KINDS = { picture: ["Picture", "그림"], pdf: ["PDF"] };
export const mediaURL = (f) => `${BASE}/shown/${f.id}?at=${f.at}`;
const open = (href, ...body) => h("a", { href, target: "_blank", rel: "noopener" }, ...body);
const bytes = (n) => `${short(n)}B`;

/// A file by its name; one that no browser shows is saved.
export const chip = (f) => {
  const label = [h("b", null, f.name), " ", h("span.quiet", null, `${tr(...(KINDS[f.kind] ?? ["File", "파일"]))}, ${bytes(f.size)}`)];
  return f.kind === "picture" ? pictureLink(mediaURL(f), f.name, label) : open(mediaURL(f), ...label);
};
export const chips = (files) => h("div.named", null, files.slice(0, FEW).map(chip), files.length > FEW && h("span.quiet", null, tr(`and ${count(files.length - FEW)} more`, `외 ${count(files.length - FEW)}개`)));

/// A picture that could not be loaded says so in words.
export function orWhy(img) {
  const why = h("p.note.bad", { role: "status", hidden: true }, tr("Could not load this picture.", "그림을 불러오지 못했습니다."));
  const loaded = (well) => { img.hidden = !well; why.hidden = well; };
  img.onload = () => loaded(true);
  img.onerror = () => loaded(false);
  return why;
}
// The browser asks for a picture once. One that failed is asked for a few times more, and again when a
// lost connection is back.
const tries = new WeakMap();
const again = (img) => {
  const src = img.getAttribute("src");
  if (!img.isConnected || !img.complete || img.naturalWidth || !src) return;
  img.removeAttribute("src"); // Safari asks for the same address only when it was gone
  img.src = src;
};
globalThis.document?.addEventListener?.("error", ({ target: img }) => {
  const n = tries.get(img) ?? 0;
  if (img.nodeName !== "IMG" || n > 2) return;
  tries.set(img, n + 1);
  setTimeout(again, [2000, 8000, 30_000][n], img);
}, true);
for (const back of ["online", "oms-back"]) globalThis.addEventListener?.(back, () => {
  for (const img of document.images ?? []) { tries.delete(img); again(img); }
});

// Android can hand a new window to a custom tab, where the API navigation is
// no longer same-origin. Keep the image inside the authenticated page instead.
export function pictureLink(src, label, body, always = false) {
  const link = open(src, body);
  link.setAttribute("data-picture", label);
  link.onclick = (event) => {
    if (event.ctrlKey || event.metaKey || event.shiftKey || event.altKey) return;
    const mobile = matchMedia("(pointer: coarse), (max-width: 1000px), (display-mode: standalone)").matches;
    const group = link.closest(".gallery") || link.closest(".pictures");
    if (!mobile && !always && !group?.classList.contains("gallery")) return;
    event.preventDefault();
    const siblings = [...(group?.querySelectorAll("a[data-picture]") ?? [])].slice(0, 320);
    const images = siblings.includes(link) ? siblings : [link];
    const gallery = link.closest(".gallery");
    const host = gallery?.closest("dialog");
    const previous = host && [...host.children];
    const top = host?.scrollTop;
    const img = h("img", { alt: label, draggable: "false" });
    const frame = h("div.zoom.viewer", { tabindex: 0 }, img, orWhy(img));
    const position = h("span.quiet", { role: "status" });
    const prev = tool("Previous", () => show(index - 1));
    const next = tool(tr("Next", "다음"), () => show(index + 1));
    const external = !mobile && open(src, tr("Open in new tab", "새 탭에서 열기"));
    const zoom = tool("Actual size", () => {
      if (img.classList.contains("actual")) fit();
      else { img.classList.add("actual"); zoom.textContent = tr("Fit"); }
    });
    let index, pinch, swipe;
    const back = host && tool("Gallery", () => {
      host.replaceChildren(...previous); host.scrollTop = top; link.focus({ preventScroll: true });
    });
    const dialog = sheet(label, frame, h("div.tools", null, back, images.length > 1 && [prev, position, next], zoom, external));
    function fit() {
      img.classList.remove("actual"); img.style.width = ""; frame.scrollTop = frame.scrollLeft = 0;
      zoom.textContent = tr("Actual size"); pinch = swipe = null;
    }
    function show(n) {
      if (!images[n]) return;
      index = n; fit();
      img.src = images[n].getAttribute("href"); img.alt = images[n].dataset.picture;
      dialog.querySelector("h2").textContent = img.alt;
      if (external) external.href = img.src;
      prev.disabled = n === 0; next.disabled = n === images.length - 1;
      position.textContent = `${n + 1} / ${images.length}`;
    }
    frame.onkeydown = (e) => {
      if (e.key === "ArrowLeft" || e.key === "ArrowRight") {
        e.preventDefault(); show(index + (e.key === "ArrowLeft" ? -1 : 1));
      }
    };
    const distance = ([a, b]) => Math.hypot(a.clientX - b.clientX, a.clientY - b.clientY);
    frame.addEventListener("touchstart", (e) => {
      swipe = e.touches.length === 1 && !img.classList.contains("actual") ? e.touches[0] : null;
      if (e.touches.length !== 2 || !img.width) return;
      const rect = img.getBoundingClientRect(), [a, b] = e.touches;
      const x = (a.clientX + b.clientX) / 2 - rect.left, y = (a.clientY + b.clientY) / 2 - rect.top;
      pinch = { distance: Math.max(1, distance(e.touches)), width: rect.width, x, y, left: frame.scrollLeft, top: frame.scrollTop };
    });
    frame.addEventListener("touchmove", (e) => {
      if (!pinch || e.touches.length !== 2) return;
      e.preventDefault();
      const width = Math.max(32, Math.min(8192, pinch.width * distance(e.touches) / pinch.distance));
      img.classList.add("actual"); img.style.width = `${width}px`; zoom.textContent = tr("Fit");
      frame.scrollLeft = pinch.left + pinch.x * (width / pinch.width - 1);
      frame.scrollTop = pinch.top + pinch.y * (width / pinch.width - 1);
    }, { passive: false });
    frame.addEventListener("touchend", (e) => {
      const start = swipe, end = e.changedTouches[0]; pinch = swipe = null;
      if (start && end && Math.abs(end.clientY - start.clientY) < 50 && Math.abs(end.clientX - start.clientX) > 70) show(index + (end.clientX < start.clientX ? 1 : -1));
    });
    frame.addEventListener("touchcancel", () => { pinch = swipe = null; });
    show(images.indexOf(link)); frame.focus({ preventScroll: true });
  };
  return link;
}
const image = (src, alt, f, always) => pictureLink(src, alt, h("img", { src, alt, loading: "lazy", width: f?.width, height: f?.height }), always);

/// What a text names: pictures to be seen, and the others by their names.
const save = (f) => h("a.save-file", { href: mediaURL(f), download: f.name, "aria-label": tr(`Download ${f.name}`, `${f.name} 다운로드`) }, tr("Download", "다운로드"));
export function named(files, downloads = true) {
  if (!files?.length) return null;
  const pictures = files.filter((f) => f.kind === "picture");
  const others = files.filter((f) => f.kind !== "picture");
  return [
    pictures.length > 0 && h("div.pictures", null, pictures.map((f) => h("figure", null,
      image(mediaURL(f), f.name, f, !!f.artifact || pictures.length > 1),
      h("figcaption", null, h("span", { title: f.name }, f.name), downloads && save(f))))),
    others.length > 0 && h("div.named", null, others.map((f) => [chip(f), downloads && save(f)]))];
}

/// The pictures that an entry of a conversation holds.
export const held = (session, e) => h("div.pictures", null, Array.from({ length: Math.min(e.images, 2 * MOST) }, (_, n) =>
  h("figure", null, image(`${BASE}/sessions/${session}/picture?entry=${encodeURIComponent(e.id)}&n=${n}`, `Picture ${n + 1} of this message`))));

function enlarge(p, n) {
  const src = `${BASE}/pictures/${p.id}`;
  const label = `Picture ${n + 1} to send`;
  return image(src, label, p, true);
}

/// Those that wait in the box or were sent from it.
export const added = (pictures, away) => pictures?.length > 0 && h("div.added", null, pictures.map((p, n) =>
  h("figure", { "data-key": p.id },
    p.name ? h("figcaption.attached", null, h("b", { title: p.name }, p.name), h("span.quiet", null, bytes(p.size)))
      : enlarge(p, n),
    away && h("button", { type: "button", "aria-label": tr(`Take ${p.name ? "file" : "picture"} ${n + 1} away`, `${p.name ? "파일" : "사진"} ${n + 1} 빼기`), onclick: (e) => away(p, e) }, "\u00d7"))));

/// Gives a picture of the user to OMS, drawn anew: smaller, and without the place where a phone took
/// it.
export async function give(file) {
  if (!file.type.startsWith("image/")) {
    const { name, size } = file;
    if (!size || size > 8 * 1024 * 1024) throw Error(tr("Choose a non-empty file up to 8 MiB", "비어 있지 않은 8 MiB 이하 파일을 고르세요"));
    if (!name.trim() || /[\\/\x00-\x1f\x7f]/.test(name) || new TextEncoder().encode(name).length > 255) throw Error(tr("Choose a shorter, plain file name", "더 짧고 단순한 파일 이름을 쓰세요"));
    const { id } = await send("/attachments", file.slice(0, size, "application/octet-stream"));
    if (!/^[a-f0-9]{32}\.bin$/.test(id)) throw Error(tr("The file receipt could not be read", "파일 접수 결과를 읽지 못했습니다"));
    return { id, name, size };
  }
  let from;
  try { from = await createImageBitmap(file); } catch { throw new Error(tr(`${file.name || "it"} is no picture that this browser can read`, `이 브라우저에서 읽을 수 없는 사진입니다: ${file.name || "이름 없음"}`)); }
  const by = Math.min(1, SIDE / Math.max(from.width, from.height));
  const to = document.createElement("canvas");
  [to.width, to.height] = [from.width, from.height].map((n) => Math.max(1, Math.round(n * by)));
  const pen = to.getContext("2d");
  const drawn = (type, quality) => new Promise((done, not) => to.toBlob((b) => (b ? done(b) : not(new Error(tr("the browser could not draw it", "브라우저가 그리지 못했습니다")))), type, quality));
  try { pen.drawImage(from, 0, 0, to.width, to.height); }
  finally { from.close(); }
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
  return send("/pictures", out);
}

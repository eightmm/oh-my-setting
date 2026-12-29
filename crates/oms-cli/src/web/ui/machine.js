// One machine: what OMS keeps of it and how old that is. Only its button connects to it.
import { count, h, known, some, when } from "./dom.js";
import { refresh, use } from "./api.js";
import { Actions, ask, button } from "./act.js";
import { empty, facts, ill, jobTable, note, omsState, part, reads, section, stands, tailscale, title, unheard } from "./parts.js";

/// Where nothing may be started nothing is looked at either.
const CLOSED = { disabled: "This machine is registered, but the configuration blocks OMS connections.", expired: "Its use has ended, so OMS does not connect to it." };

const limits = (s) => [s.max_gpus ? `jobs of at most ${some(s.max_gpus, "GPU")}` : "jobs without a GPU", `, ${count(s.max_hours)} h each, ${count(s.max_jobs)} at once`,
  s.partitions.length > 0 && `, in ${s.partitions.join(", ")}`, s.account && `, charged to ${s.account}`];

export function machine(name, draw) {
  const path = `/machines/${encodeURIComponent(name)}`;
  const actions = new Actions(name, draw, path);
  const look = async () => {
    await actions.send("look", "The look", `Asking ${name}\u2026 This can take up to 2 minutes.`, "look", {}, ({ result, message }) =>
      (result === "looked" ? ["good", "This is what it says now."] : ["warn", `It gave no answer: ${message}.`]));
    refresh("/machines");
  };
  const sure = () => ask(`Look at ${name} now?`, [h("p", null, "OMS connects to it once, with your SSH, and reads its hardware, load, programs, disks and queue. It starts nothing there. What it said within the last minute is not asked for again.")], "Look now", look);
  return {
    title: () => name,
    up: () => "#/machines",
    render() {
      const r = use(path);
      if (unheard(r)) return [title("Machine ", h("code", null, name)), note("warn", "The configuration has no machine of this name."),
        h("a", { href: "#/machines" }, "Go to the machines")];
      return [title(name, r.data && (CLOSED[r.data.state] ? omsState(r.data.state) : stands(r.data))), part(r, (m) => {
        const may = reads() === false && !CLOSED[m.state];
        return [
          !CLOSED[m.state] && m.off?.length > 0 && note("warn", ill(m)),
          note("quiet", CLOSED[m.state] || (may ? "As OMS last saw it. This page connects to it only when you say so." : "As OMS last saw it. This page does not connect to it.")),
          may && h("div.tools", null, button("Look now\u2026", sure, actions.busy)),
          actions.told({}, "look"),
          facts([
            ["Tailscale", m.tailscale && [tailscale(m.tailscale),
              h("div.quiet", null, "A saved status, not an SSH check. ", h("code", null, "oms machines --discover"), " on the OMS host updates it.")]],
            ["System", m.tailscale?.os],
            ["Last connection", m.last ? [when(m.last.at), m.last.detail && h("div.quiet", null, m.last.detail)] : "never"],
            ["Looked at", m.looked_at ? when(m.looked_at) : "never"],
            ["Last look failed", m.failed && [when(m.failed.at), h("div.quiet", null, m.failed.message)]],
            ["Role", known(m.role)],
            ["Scheduler", m.scheduler || "none"],
            ["OMS may submit", m.submit ? limits(m.submit) : m.scheduler && "no jobs"],
            ["Usable until", m.until],
            ["Data in", m.data && h("code", null, m.data)],
            ["Note", m.note],
          ], "wide"),
          section("What it has", m.looked_at && h("span.quiet", null, "as of ", when(m.looked_at)), m.facts.length ? [
            h("ul.plain.said", null, m.facts.map((line) => h("li", null, line))),
            m.facts.some((line) => / then\b/.test(line)) && empty("\u201cthen\u201d marks what changes fast and is old by now."),
          ] : empty(CLOSED[m.state] ? "No hardware details on file." : "OMS has not looked at it yet.")),
          section("Started there by OMS", null, m.jobs.length ? jobTable(m.jobs) : empty("Nothing that OMS still keeps.")),
        ];
      })];
    },
    close: () => actions.close(),
  };
}

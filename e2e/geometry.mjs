// What the browser really drew, measured from the DOM: the line of every edge, the box of every
// node, and the boxes of the texts beside them, of the titles of the frames and of the badges
// pinned on the nodes. `untidy` lists what is wrong with the picture: a flow drawn through a node
// or an artifact it has nothing to do with, a flow drawn through a text, a title or a badge,
// texts on each other, two flows drawn as one line. `crossings` lists the flows that cross.
// It shares no code with the backend's layout, which says where things go.

/** Waits until the canvas shows the lines the backend worked out for the graph as it is now. */
export async function drawn(page) {
  await page.waitForSelector(".canvas[data-drawn='yes']");
  await page.waitForTimeout(80);
}

/**
 * Waits until the canvas shows the backend's lines and has a line for every edge of the graph:
 * the lines between the inner steps of a frame come a moment after the frame itself. A line that
 * never comes is not waited for longer than a few seconds; `untidy` then says it is not drawn.
 */
async function allDrawn(page, graph) {
  await drawn(page);
  const all = (n) => document.querySelectorAll(".react-flow__edge path.tg-edge").length >= n;
  await page.waitForFunction(all, graph.edges.length, { timeout: 5000 }).catch(() => {});
}

/** Lines, node boxes and text boxes of the diagram on the page, in screen pixels. */
export async function measure(page) {
  return page.evaluate(() => {
    const box = (r) => [r.left, r.top, r.right, r.bottom];
    const lines = [...document.querySelectorAll(".react-flow__edge")].map((g) => {
      const path = g.querySelector("path.tg-edge");
      const m = path.getScreenCTM();
      const length = path.getTotalLength();
      const pts = [];
      for (let at = 0; at <= length; at += 1.5) {
        const p = path.getPointAtLength(at).matrixTransform(m);
        pts.push([p.x, p.y]);
      }
      const end = path.getPointAtLength(length).matrixTransform(m);
      pts.push([end.x, end.y]);
      return { id: g.getAttribute("data-id"), pts, d: path.getAttribute("d") };
    });
    const nodes = [...document.querySelectorAll(".react-flow__node")].map((n) => ({
      id: n.getAttribute("data-id"),
      box: box(n.getBoundingClientRect()),
    }));
    // The name beside an event or a gate: the boxes of its lines of text as painted, not of the
    // elements around them (which are as wide as the room the name has).
    const names = [...document.querySelectorAll(".react-flow__node .label.outside")].flatMap((label) => {
      const id = label.closest(".react-flow__node").getAttribute("data-id");
      const texts = document.createTreeWalker(label, NodeFilter.SHOW_TEXT);
      const out = [];
      for (let text = texts.nextNode(); text; text = texts.nextNode()) {
        const range = document.createRange();
        range.selectNodeContents(text);
        // A name cut to the room it has is painted no wider than its element, whatever its text would take.
        const room = label.classList.contains("cut") ? label.getBoundingClientRect() : null;
        for (const r of range.getClientRects()) {
          const [left, right] = room ? [Math.max(r.left, room.left), Math.min(r.right, room.right)] : [r.left, r.right];
          if (right - left > 0.5 && r.height > 0.5) out.push({ id, box: [left, r.top, right, r.bottom] });
        }
      }
      return out;
    });
    const labels = [...document.querySelectorAll(".tg-edge-label")].map((l) => ({
      id: l.getAttribute("data-edge"),
      text: l.innerText.replace(/\s+/g, " "),
      box: box(l.getBoundingClientRect()),
    }));
    // The text of a title as painted, and every badge that is shown.
    const painted = (el) => {
      const range = document.createRange();
      range.selectNodeContents(el);
      return [...range.getClientRects()].filter((r) => r.width > 0.5 && r.height > 0.5);
    };
    const titles = [...document.querySelectorAll(".react-flow__node .label.frame-title")].flatMap((title) => {
      const id = title.closest(".react-flow__node").getAttribute("data-id");
      const clip = title.getBoundingClientRect();
      return painted(title).map((r) => ({ id, box: [r.left, r.top, Math.min(r.right, clip.right), r.bottom] }));
    });
    const badges = [...document.querySelectorAll(".react-flow__node .badge")]
      .map((b) => ({ id: b.closest(".react-flow__node").getAttribute("data-id"), text: b.innerText.trim(), box: box(b.getBoundingClientRect()) }))
      .filter((b) => b.box[2] - b.box[0] > 0.5);
    const zoom = new DOMMatrix(getComputedStyle(document.querySelector(".react-flow__viewport")).transform).a;
    return { lines, nodes, names, labels, titles, badges, zoom };
  });
}

const inside = (p, b, by) => p[0] > b[0] + by && p[0] < b[2] - by && p[1] > b[1] + by && p[1] < b[3] - by;
const overlap = (a, b, by) => a[0] < b[2] - by && b[0] < a[2] - by && a[1] < b[3] - by && b[1] < a[3] - by;

/**
 * What is wrong with the picture on the page, in words; empty when it is tidy.
 * `process` is the process as the API gives it (its graph says which nodes a flow belongs to).
 */
export async function untidy(page, process, { wait = true } = {}) {
  const g = process.graph;
  if (wait) await allDrawn(page, g);
  const m = await measure(page);
  const node = Object.fromEntries(g.nodes.map((n) => [n.id, n]));
  const ancestors = (id) => {
    const out = [];
    for (let at = node[id]?.parent; at && out.length < 50; at = node[at]?.parent) out.push(at);
    return out;
  };
  // Lanes and pools lie under everything; all else is in the way of a flow, data objects and notes too.
  const flowNode = (n) => process.resolved[n.id]?.category !== "container";
  const flows = new Set(g.edges.filter((e) => (e.kind ?? "bpmn:sequenceFlow") === "bpmn:sequenceFlow" || e.kind.startsWith("vsm:")).map((e) => e.id));
  const name = (e) => `${e.source} -> ${e.target}`;
  const out = [];
  // A few pixels at the scale of the page: a line may run along a border, and touch its own node.
  const slack = 3 * m.zoom;
  for (const e of g.edges) {
    const line = m.lines.find((l) => l.id === e.id);
    if (!line) {
      out.push(`${name(e)} is not drawn`);
      continue;
    }
    if (!flows.has(e.id)) continue;
    const around = new Set([e.source, e.target, ...ancestors(e.source), ...ancestors(e.target)]);
    for (const n of g.nodes) {
      if (!flowNode(n) || around.has(n.id)) continue;
      if (ancestors(n.id).some((a) => a === e.source || a === e.target)) continue;
      if (n.attached_to === e.source || n.attached_to === e.target) continue;
      const box = m.nodes.find((x) => x.id === n.id)?.box;
      if (box && line.pts.some((p) => inside(p, box, slack))) out.push(`${name(e)} runs through '${n.id}'`);
    }
    for (const end of [e.source, e.target]) {
      const box = m.nodes.find((x) => x.id === end)?.box;
      if (e.source !== e.target && box && line.pts.some((p) => inside(p, box, slack))) out.push(`${name(e)} runs back through its own '${end}'`);
    }
    for (const text of m.names) {
      if (line.pts.some((p) => inside(p, text.box, 0.5))) out.push(`${name(e)} runs through the name of '${text.id}'`);
    }
    for (const label of m.labels) {
      // How often an item took a flow without a name ("×2") is written on the line itself.
      if (label.id === e.id && /^×\d+$/.test(label.text)) continue;
      if (line.pts.some((p) => inside(p, label.box, 1))) out.push(`${name(e)} runs through the label '${label.text}'`);
    }
    for (const title of m.titles) {
      if (line.pts.some((p) => inside(p, title.box, 0.5))) out.push(`${name(e)} runs through the title of '${title.id}'`);
    }
    for (const badge of m.badges) {
      if (line.pts.some((p) => inside(p, badge.box, 0.5))) out.push(`${name(e)} runs through the badge '${badge.text}' of '${badge.id}'`);
    }
  }
  for (const pair of together(m, g, flows)) out.push(`${pair} are drawn as one line`);
  m.labels.forEach((a, i) => {
    for (const b of m.labels.slice(i + 1)) if (overlap(a.box, b.box, 1)) out.push(`the labels '${a.text}' and '${b.text}' overlap`);
    for (const b of m.names) if (overlap(a.box, b.box, 1)) out.push(`the label '${a.text}' sits on the name of '${b.id}'`);
  });
  m.names.forEach((a, i) => {
    for (const b of m.names.slice(i + 1)) if (a.id !== b.id && overlap(a.box, b.box, 1)) out.push(`the names of '${a.id}' and '${b.id}' overlap`);
  });
  for (const title of m.titles) {
    for (const a of m.labels) if (overlap(a.box, title.box, 1)) out.push(`the label '${a.text}' sits on the title of '${title.id}'`);
    for (const a of m.names) if (overlap(a.box, title.box, 1)) out.push(`the name of '${a.id}' sits on the title of '${title.id}'`);
  }
  for (const badge of m.badges) {
    for (const a of m.labels) if (overlap(a.box, badge.box, 1)) out.push(`the label '${a.text}' sits on the badge '${badge.text}' of '${badge.id}'`);
  }
  // A diagram with lines missing: say what the page showed, so a failure can be told apart from a slow page.
  if (out.some((o) => o.endsWith(" is not drawn"))) {
    const seen = await page.evaluate(() => ({
      url: location.pathname + location.search,
      drawn: document.querySelector(".canvas")?.getAttribute("data-drawn") ?? "no canvas",
      nodes: document.querySelectorAll(".react-flow__node").length,
      edges: document.querySelectorAll(".react-flow__edge").length,
    }));
    out.push(`the page showed ${JSON.stringify(seen)}`);
  }
  return [...new Set(out)];
}

// Two lines as the browser drew them, point by point (a point every 1.5px along each).
// They run as one where a stretch of one lies on the other; they cross where one passes from one
// side of the other to the other side. Flows that leave a node by the same side, or arrive at one
// by the same side, are one line from there on: that is how a split and a merge are drawn.
// What carries the work from one node to the next. The information flows of a value stream, like
// associations and message flows, may cross what they like.
const CARRIES = new Set(["bpmn:sequenceFlow", "vsm:push", "vsm:pull", "vsm:shipment"]);

function meet(m, g, flows) {
  const lines = g.edges.filter((e) => flows.has(e.id) && CARRIES.has(e.kind ?? "bpmn:sequenceFlow")).map((e) => ({ e, pts: m.lines.find((l) => l.id === e.id)?.pts })).filter((l) => l.pts);
  const near = 3 * m.zoom;
  const far = (p, q) => Math.max(Math.abs(p[0] - q[0]), Math.abs(p[1] - q[1]));
  const out = { together: [], crossings: [] };
  lines.forEach((a, i) => {
    for (const b of lines.slice(i + 1)) {
      const name = `${a.e.source} -> ${a.e.target} and ${b.e.source} -> ${b.e.target}`;
      const ends = [];
      if (far(a.pts[0], b.pts[0]) < near) ends.push(a.pts[0]);
      if (far(a.pts.at(-1), b.pts.at(-1)) < near) ends.push(a.pts.at(-1));
      // The runs of points of `a` that lie on `b`.
      const on = a.pts.map((p) => b.pts.some((q) => far(p, q) < near));
      let run = [];
      const runs = [];
      a.pts.forEach((p, k) => {
        if (on[k]) run.push(p);
        if ((!on[k] || k === a.pts.length - 1) && run.length) {
          runs.push(run);
          run = [];
        }
      });
      for (const r of runs) {
        // A point every 1.5px of the diagram: so many pixels of the page apart.
        const long = (r.length - 1) * 1.5 * m.zoom > 4 * near;
        const fromAnEnd = ends.some((end) => far(r[0], end) < 2 * near || far(r.at(-1), end) < 2 * near);
        if (long && !fromAnEnd) out.together.push(name);
        // A short run away from the ends: the lines meet there, at a crossing or a touch.
        if (!long && !ends.some((end) => far(r[0], end) < 4 * near)) {
          const mid = r[Math.floor(r.length / 2)];
          out.crossings.push(`${a.e.source} -> ${a.e.target} crosses ${b.e.source} -> ${b.e.target} at ${Math.round(mid[0])}, ${Math.round(mid[1])}`);
        }
      }
    }
  });
  return out;
}

function together(m, g, flows) {
  return [...new Set(meet(m, g, flows).together)];
}

/** The flows that cross on the page, in words: none where the layout found a way around. */
export async function crossings(page, process) {
  const g = process.graph;
  await allDrawn(page, g);
  const m = await measure(page);
  const flows = new Set(g.edges.filter((e) => (e.kind ?? "bpmn:sequenceFlow") === "bpmn:sequenceFlow" || e.kind.startsWith("vsm:")).map((e) => e.id));
  return meet(m, g, flows).crossings;
}

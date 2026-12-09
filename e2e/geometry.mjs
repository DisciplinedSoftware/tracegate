// What the browser really drew, measured from the DOM: the line of every edge, the box of every
// node, and the boxes of the texts beside them. `untidy` lists what is wrong with the picture:
// a flow drawn through a node it has nothing to do with, a flow drawn through a text, texts on
// each other. It shares no code with the backend's layout, which says where things go.

/** Waits until the canvas shows the lines the backend worked out for the graph as it is now. */
export async function drawn(page) {
  await page.waitForSelector(".canvas[data-drawn='yes']");
  await page.waitForTimeout(80);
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
        for (const r of range.getClientRects()) if (r.width > 0.5 && r.height > 0.5) out.push({ id, box: box(r) });
      }
      return out;
    });
    const labels = [...document.querySelectorAll(".tg-edge-label")].map((l) => ({
      id: l.getAttribute("data-edge"),
      text: l.innerText.replace(/\s+/g, " "),
      box: box(l.getBoundingClientRect()),
    }));
    const zoom = new DOMMatrix(getComputedStyle(document.querySelector(".react-flow__viewport")).transform).a;
    return { lines, nodes, names, labels, zoom };
  });
}

const inside = (p, b, by) => p[0] > b[0] + by && p[0] < b[2] - by && p[1] > b[1] + by && p[1] < b[3] - by;
const overlap = (a, b, by) => a[0] < b[2] - by && b[0] < a[2] - by && a[1] < b[3] - by && b[1] < a[3] - by;

/**
 * What is wrong with the picture on the page, in words; empty when it is tidy.
 * `process` is the process as the API gives it (its graph says which nodes a flow belongs to).
 */
export async function untidy(page, process, { wait = true } = {}) {
  if (wait) await drawn(page);
  const m = await measure(page);
  const g = process.graph;
  const node = Object.fromEntries(g.nodes.map((n) => [n.id, n]));
  const ancestors = (id) => {
    const out = [];
    for (let at = node[id]?.parent; at && out.length < 50; at = node[at]?.parent) out.push(at);
    return out;
  };
  const flowNode = (n) => !["artifact", "container"].includes(process.resolved[n.id]?.category);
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
      if (line.pts.some((p) => inside(p, label.box, 1))) out.push(`${name(e)} runs through the label '${label.text}'`);
    }
  }
  m.labels.forEach((a, i) => {
    for (const b of m.labels.slice(i + 1)) if (overlap(a.box, b.box, 1)) out.push(`the labels '${a.text}' and '${b.text}' overlap`);
    for (const b of m.names) if (overlap(a.box, b.box, 1)) out.push(`the label '${a.text}' sits on the name of '${b.id}'`);
  });
  m.names.forEach((a, i) => {
    for (const b of m.names.slice(i + 1)) if (a.id !== b.id && overlap(a.box, b.box, 1)) out.push(`the names of '${a.id}' and '${b.id}' overlap`);
  });
  return [...new Set(out)];
}

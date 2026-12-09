// BPMN 2.0 interchange of what the engine executes: a process using every executable element is
// created through REST, exported, read by bpmn-moddle (the parser of bpmn.io and Camunda Modeler)
// without a single warning, and imported again into the same diagram.
//   TRACEGATE_URL=http://127.0.0.1:8791 node bpmn.mjs
import assert from "node:assert/strict";
import { BpmnModdle } from "bpmn-moddle";
const base = process.env.TRACEGATE_URL ?? "http://127.0.0.1:8791";

async function call(method, route, body) {
  const response = await fetch(`${base}/api${route}`, {
    method,
    headers: body === undefined ? {} : { "content-type": "application/json" },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const result = await response.json();
  assert.equal(response.status, 200, `${method} ${route}: ${JSON.stringify(result)}`);
  return result;
}

const source = `
name: Every executable element
description: One of each element the engine executes.
nodes:
  - { id: placed, kind: "bpmn:startEvent", name: Order placed, data: { event_type: message, message: order } }
  - { id: nightly, kind: "bpmn:startEvent", name: Every night, data: { event_type: timer, cycle: R/P1D } }
  - { id: count, kind: "bpmn:task", name: Count, data: { task_type: script, set: { tries: "0", label: "'run ' + who" } } }
  - id: route
    kind: "bpmn:task"
    name: Route
    data:
      task_type: businessRule
      result_variable: lane
      decision:
        hit_policy: first
        inputs: [tries]
        outputs: [lane]
        rules:
          - { when: ["> 2"], then: ["'slow'"] }
          - { when: ["-"], then: ["'fast'"] }
  - { id: probe, kind: "bpmn:task", name: Probe, data: { task_type: script, script: "print('a < b & c')", script_format: python } }
  - { id: build, kind: "bpmn:subProcess", name: Build, description: Compile and package. }
  - { id: s, kind: "bpmn:startEvent", parent: build }
  - { id: compile, kind: "bpmn:task", name: Compile, parent: build, data: { task_type: service }, run: { command: "make", allow_failure: true } }
  - { id: built, kind: "bpmn:exclusiveGateway", name: "Built?", parent: build }
  - { id: pack, kind: "bpmn:subProcess", name: Package, parent: build }
  - { id: zip, kind: "bpmn:task", name: Zip, parent: pack }
  - { id: warn, kind: "bpmn:intermediateEvent", name: Running late, parent: build, auto_complete: true, data: { event_type: escalation, escalation: LATE } }
  - { id: good, kind: "bpmn:endEvent", parent: build }
  - { id: bad, kind: "bpmn:endEvent", name: Broken, parent: build, data: { event_type: error, error: BROKEN } }
  - { id: late, kind: "bpmn:boundaryEvent", name: Too late, attached_to: build, data: { event_type: timer, duration: 90m } }
  - { id: broke, kind: "bpmn:boundaryEvent", name: Broke, attached_to: build, data: { event_type: error, error: BROKEN } }
  - { id: heads_up, kind: "bpmn:boundaryEvent", name: Heads up, attached_to: build, data: { event_type: escalation, escalation: LATE, interrupting: false } }
  - { id: remark, kind: "bpmn:boundaryEvent", name: Remark, attached_to: build, data: { event_type: message, message: remark, correlation_key: "\${order_id}", interrupting: false } }
  - { id: undo_build, kind: "bpmn:boundaryEvent", attached_to: build, data: { event_type: compensation } }
  - { id: clean, kind: "bpmn:task", name: Clean up, data: { for_compensation: true } }
  - { id: wait, kind: "bpmn:eventBasedGateway", name: "Paid in time?" }
  - { id: paid, kind: "bpmn:intermediateEvent", name: Payment, data: { event_type: message, message: payment, correlation_key: "\${order_id}" } }
  - { id: timeout, kind: "bpmn:intermediateEvent", name: Two weeks, data: { event_type: timer, duration: 14d } }
  - { id: released, kind: "bpmn:intermediateEvent", name: Released, data: { event_type: signal, signal: release } }
  - { id: confirm, kind: "bpmn:task", name: Await confirmation, data: { task_type: receive, message: confirmed } }
  - { id: thrice, kind: "bpmn:boundaryEvent", name: Thrice, attached_to: confirm, data: { event_type: timer, cycle: R3/10m, interrupting: false } }
  - { id: low, kind: "bpmn:boundaryEvent", name: Running low, attached_to: confirm, data: { event_type: conditional, condition: "stock < 0", interrupting: false } }
  - { id: tell, kind: "bpmn:task", name: Tell, data: { task_type: send, message: payment, ttl: 10m } }
  - { id: stock, kind: "bpmn:intermediateEvent", name: Stock is back, data: { event_type: conditional, condition: "stock > 0" } }
  - { id: deadline, kind: "bpmn:intermediateEvent", name: Launch day, data: { event_type: timer, date: "2030-01-01T09:00:00Z" } }
  - { id: port, kind: "bpmn:callActivity", name: Port module, data: { called_process: Port one module, input: { unit: module }, output: { ported: translate.ok }, multi_instance: { collection: modules, element: module } } }
  - { id: sign, kind: "bpmn:task", name: Sign, data: { task_type: user, multi_instance: { collection: reviewers, element: reviewer, sequential: true, completion_condition: "instances.completed >= 2" } } }
  - { id: poll, kind: "bpmn:task", name: Poll, data: { loop: { condition: "not ready", test_before: true, max: 5 } } }
  - { id: enough, kind: "bpmn:inclusiveGateway", name: "Enough?" }
  - { id: jump, kind: "bpmn:intermediateEvent", name: To the end, auto_complete: true, data: { event_type: link, link: finish } }
  - { id: land, kind: "bpmn:intermediateEvent", name: From anywhere, data: { event_type: link, link: finish } }
  - { id: undo, kind: "bpmn:intermediateEvent", name: Undo the build, auto_complete: true, data: { event_type: compensation, activity: build } }
  - { id: quorum, kind: "bpmn:complexGateway", name: Quorum, data: { activation_condition: "arrived >= 2" } }
  - { id: booking, kind: "bpmn:subProcess", name: Booking, data: { transaction: true } }
  - { id: reserve, kind: "bpmn:task", name: Reserve, parent: booking }
  - { id: void, kind: "bpmn:endEvent", name: Void, parent: booking, data: { event_type: cancel } }
  - { id: booking_cancelled, kind: "bpmn:boundaryEvent", name: Booking cancelled, attached_to: booking, data: { event_type: cancel } }
  - { id: sort_out, kind: "bpmn:subProcess", name: Sort out, data: { ad_hoc: true, completion_condition: sorted, cancel_remaining: false } }
  - { id: tidy, kind: "bpmn:task", name: Tidy, parent: sort_out }
  - { id: on_cancel, kind: "bpmn:subProcess", name: On cancel, data: { triggered_by_event: true } }
  - { id: cancelled, kind: "bpmn:startEvent", name: Cancelled, parent: on_cancel, data: { event_type: message, message: cancel, interrupting: false } }
  - { id: refund, kind: "bpmn:task", name: Refund, parent: on_cancel }
  - { id: stop, kind: "bpmn:endEvent", name: Stop, data: { event_type: terminate } }
  - { id: shipped, kind: "bpmn:endEvent", name: Shipped, data: { event_type: message, message: shipped } }
  - id: either
    kind: "bpmn:intermediateEvent"
    name: Word or an hour
    data:
      events:
        - { event_type: message, message: word, correlation_key: "\${order_id}" }
        - { event_type: timer, duration: PT1H }
  - id: both
    kind: "bpmn:boundaryEvent"
    name: Ping and pong
    attached_to: confirm
    data:
      parallel: true
      interrupting: false
      events:
        - { event_type: signal, signal: ping }
        - { event_type: signal, signal: pong }
        - { event_type: conditional, condition: "=stock < 0" }
  - id: all_out
    kind: "bpmn:endEvent"
    name: All out
    data:
      events:
        - { event_type: signal, signal: release }
        - { event_type: message, message: shipped }
        - { event_type: escalation, escalation: LATE }
        - { event_type: error, error: BROKEN }
  - { id: claim, kind: "bpmn:task", name: Receive claim, data: { task_type: receive, message: claim, instantiate: true } }
  - { id: ways_in, kind: "bpmn:eventBasedGateway", name: Ways in, data: { instantiate: true, event_gate_type: parallel } }
  - { id: by_form, kind: "bpmn:intermediateEvent", name: Form, data: { event_type: message, message: form } }
  - { id: monthly, kind: "bpmn:intermediateEvent", name: Monthly, data: { event_type: timer, cycle: "0 0 2 1 * ?" } }
  - { id: in_a_month, kind: "bpmn:intermediateEvent", name: In a month, data: { event_type: timer, duration: P1M } }
  - { id: sum, kind: "bpmn:task", name: Sum, data: { task_type: script, script_format: feel, script: "sum(amounts)", result_variable: total } }
  - { id: rate, kind: "bpmn:task", name: Rate, data: { task_type: businessRule, decision_ref: risk, result_variable: risk, map_decision_result: singleEntry } }
  - { id: retry, kind: "bpmn:task", name: Retry, data: { loop: { condition: "=tries < 3" } } }
  - { id: size, kind: "bpmn:exclusiveGateway", name: "How big?" }
edges:
  - { from: claim, to: count }
  - { from: ways_in, to: by_form }
  - { from: ways_in, to: monthly }
  - { from: by_form, to: count }
  - { from: monthly, to: count }
  - { from: sum, to: rate }
  - { from: rate, to: retry }
  - { from: retry, to: size }
  - { from: size, to: either, name: big, condition: "=total > 100" }
  - { from: size, to: in_a_month, name: small, condition: "total <= 100 && tags.includes('x')", data: { language: javascript } }
  - { from: size, to: all_out, name: odd, condition: "total = null", data: { language: feel } }
  - { from: size, to: stop, name: other }
  - { from: either, to: stop }
  - { from: in_a_month, to: stop }
  - { from: both, to: tell }
  - { from: placed, to: count }
  - { from: nightly, to: count }
  - { from: count, to: route }
  - { from: route, to: probe }
  - { from: probe, to: build }
  - { from: s, to: compile }
  - { from: compile, to: built }
  - { from: built, to: pack, name: "yes", condition: "compile.ok" }
  - { from: built, to: bad, name: "no" }
  - { from: pack, to: warn }
  - { from: warn, to: good }
  - { from: build, to: wait }
  - { from: late, to: stop }
  - { from: broke, to: stop }
  - { from: heads_up, to: tell }
  - { from: remark, to: tell }
  - { from: tell, to: stop }
  - { from: undo_build, to: clean, kind: "bpmn:association" }
  - { from: wait, to: paid }
  - { from: wait, to: timeout }
  - { from: wait, to: released }
  - { from: paid, to: confirm }
  - { from: timeout, to: stop }
  - { from: released, to: stop }
  - { from: confirm, to: stock }
  - { from: thrice, to: tell }
  - { from: low, to: tell }
  - { from: stock, to: deadline }
  - { from: deadline, to: port }
  - { from: port, to: sign }
  - { from: sign, to: poll }
  - { from: poll, to: enough }
  - { from: enough, to: quorum, name: more, condition: "tries < 3" }
  - { from: enough, to: jump, name: done }
  - { from: quorum, to: booking }
  - { from: reserve, to: void }
  - { from: booking_cancelled, to: stop }
  - { from: booking, to: sort_out }
  - { from: sort_out, to: jump }
  - { from: cancelled, to: refund }
  - { from: land, to: undo }
  - { from: undo, to: shipped }
`;

const created = await call("POST", "/processes", { source });
const exported = await call("GET", `/processes/${created.id}/source?format=bpmn`);
const { rootElement: definitions, warnings } = await new BpmnModdle().fromXML(exported.source);
assert.deepEqual(warnings.map((w) => w.message), [], "bpmn-moddle reads the export without a warning");

const roots = (type) => definitions.rootElements.filter((e) => e.$type === type);
const proc = roots("bpmn:Process")[0];
assert.equal(proc.isExecutable, true);
// Every element of the model, at any depth, by id.
const all = new Map();
(function walk(container) {
  for (const e of [...(container.flowElements ?? []), ...(container.artifacts ?? [])]) {
    all.set(e.id, e);
    walk(e);
  }
})(proc);
const el = (id) => all.get(id) ?? assert.fail(`no element ${id} in the export`);
const definition = (id) => el(id).eventDefinitions[0];

// Sub-processes hold their inner steps and the flows between them, to any depth.
const inner = (id) => el(id).flowElements.map((e) => e.id);
for (const id of ["s", "compile", "built", "pack", "warn", "good", "bad", "e_s_compile", "e_built_pack", "e_built_bad"]) {
  assert.ok(inner("build").includes(id), `${id} is inside the sub-process Build`);
}
assert.deepEqual(inner("pack"), ["zip"]);
assert.ok(!inner("build").includes("zip") && !proc.flowElements.some((e) => e.id === "compile"), "inner steps are written once, where they belong");
assert.equal(el("e_built_pack").conditionExpression.body, "=compile.ok");
assert.equal(el("built").default.id, "e_built_bad");
assert.equal(el("enough").default.id, "e_enough_jump");
assert.equal(el("compile").$type, "bpmn:ServiceTask");
// The sub-process family: a transaction with its cancel events, an ad-hoc sub-process, an event sub-process.
assert.equal(el("booking").$type, "bpmn:Transaction");
assert.deepEqual(inner("booking"), ["reserve", "void", "e_reserve_void"]);
assert.equal(definition("void").$type, "bpmn:CancelEventDefinition");
assert.equal(definition("booking_cancelled").$type, "bpmn:CancelEventDefinition");
assert.equal(el("booking_cancelled").attachedToRef, el("booking"));
assert.equal(el("sort_out").$type, "bpmn:AdHocSubProcess");
assert.equal(el("sort_out").completionCondition.body, "=sorted");
assert.equal(el("sort_out").cancelRemainingInstances, false);
assert.deepEqual(inner("sort_out"), ["tidy"]);
assert.equal(el("on_cancel").triggeredByEvent, true);
assert.deepEqual(inner("on_cancel"), ["cancelled", "refund", "e_cancelled_refund"]);
assert.equal(el("cancelled").isInterrupting, false);
assert.equal(el("placed").isInterrupting, true);
// The complex gateway with its activation condition.
assert.equal(el("quorum").$type, "bpmn:ComplexGateway");
assert.equal(el("quorum").activationCondition.body, "=arrived >= 2");

// Boundary events: resolved to the action they sit on, interrupting or not.
for (const id of ["late", "broke", "heads_up", "remark", "undo_build"]) {
  assert.equal(el(id).$type, "bpmn:BoundaryEvent");
  assert.equal(el(id).attachedToRef, el("build"), `${id} sits on Build`);
}
assert.equal(el("late").cancelActivity, true);
assert.equal(el("heads_up").cancelActivity, false);
assert.equal(definition("late").timeDuration.body, "PT5400S");
assert.equal(definition("timeout").timeDuration.body, "PT1209600S");
// Timers by cycle and by date; conditions on a boundary.
assert.equal(definition("nightly").timeCycle.body, "R/P1D");
assert.equal(definition("thrice").timeCycle.body, "R3/PT600S");
assert.equal(el("thrice").cancelActivity, false);
assert.equal(definition("deadline").timeDate.body, "2030-01-01T09:00:00Z");
assert.equal(definition("low").$type, "bpmn:ConditionalEventDefinition");
assert.equal(definition("low").condition.body, "=stock < 0");
assert.equal(el("low").attachedToRef, el("confirm"));

// Messages, signals, errors and escalations: root elements, referred to and resolved.
assert.deepEqual(
  roots("bpmn:Message").map((m) => m.name).sort(),
  ["cancel", "claim", "confirmed", "form", "order", "payment", "remark", "shipped", "word"],
);
assert.deepEqual(roots("bpmn:Signal").map((m) => m.name).sort(), ["ping", "pong", "release"]);
assert.equal(definition("placed").messageRef.name, "order");
assert.equal(definition("paid").messageRef.name, "payment");
assert.equal(definition("remark").messageRef.name, "remark");
assert.equal(definition("shipped").messageRef.name, "shipped");
assert.equal(el("confirm").$type, "bpmn:ReceiveTask");
assert.equal(el("confirm").messageRef.name, "confirmed");
assert.equal(el("tell").$type, "bpmn:SendTask");
assert.equal(el("tell").messageRef, definition("paid").messageRef, "one message, used twice");
assert.equal(definition("released").signalRef.name, "release");
assert.equal(definition("bad").errorRef.errorCode, "BROKEN");
assert.equal(definition("broke").errorRef, definition("bad").errorRef);
assert.equal(definition("warn").escalationRef.escalationCode, "LATE");
assert.equal(definition("heads_up").escalationRef, definition("warn").escalationRef);

// The other event definitions.
assert.equal(el("wait").$type, "bpmn:EventBasedGateway");
assert.equal(definition("stop").$type, "bpmn:TerminateEventDefinition");
assert.equal(definition("stock").condition.body, "=stock > 0");
assert.equal(definition("jump").name, "finish");
assert.equal(el("jump").$type, "bpmn:IntermediateThrowEvent");
assert.equal(el("land").$type, "bpmn:IntermediateCatchEvent");
assert.equal(definition("undo").$type, "bpmn:CompensateEventDefinition");
assert.equal(definition("undo").activityRef, el("build"));
assert.equal(definition("undo_build").$type, "bpmn:CompensateEventDefinition");
assert.equal(el("clean").isForCompensation, true);
const undoes = proc.artifacts.find((a) => a.id === "e_undo_build_clean");
assert.deepEqual([undoes.$type, undoes.sourceRef, undoes.targetRef], ["bpmn:Association", el("undo_build"), el("clean")]);

// Activities: called process, multi-instance, loop, script.
assert.equal(el("port").calledElement, "Port one module");
assert.equal(el("port").loopCharacteristics.$type, "bpmn:MultiInstanceLoopCharacteristics");
assert.equal(el("port").loopCharacteristics.$attrs["tracegate:collection"], "modules");
assert.equal(el("port").loopCharacteristics.$attrs["tracegate:element"], "module");
assert.equal(el("sign").loopCharacteristics.isSequential, true);
assert.equal(el("sign").loopCharacteristics.completionCondition.body, "=instances.completed >= 2");
assert.equal(el("poll").loopCharacteristics.$type, "bpmn:StandardLoopCharacteristics");
assert.deepEqual(
  [el("poll").loopCharacteristics.testBefore, el("poll").loopCharacteristics.loopMaximum, el("poll").loopCharacteristics.loopCondition.body],
  [true, 5, "=not ready"],
);
assert.deepEqual([el("count").$type, el("count").scriptFormat], ["bpmn:ScriptTask", "tracegate"]);
assert.equal(el("count").script, "label = 'run ' + who\ntries = 0");
assert.deepEqual([el("probe").$type, el("probe").scriptFormat, el("probe").script], ["bpmn:ScriptTask", "python", "print('a < b & c')"]);
assert.equal(el("route").$type, "bpmn:BusinessRuleTask");
assert.equal(JSON.parse(el("route").$attrs["tracegate:data"]).decision.rules.length, 2, "the decision table travels in tracegate:data");

// Events with several definitions: each is written, with what it refers to; a catching one says
// when it needs them all.
const definitions_of = (id) => el(id).eventDefinitions.map((d) => d.$type.replace("bpmn:", "").replace("EventDefinition", ""));
assert.deepEqual(definitions_of("either"), ["Message", "Timer"]);
assert.equal(el("either").eventDefinitions[0].messageRef.name, "word");
assert.equal(el("either").eventDefinitions[1].timeDuration.body, "PT1H");
assert.equal(el("either").parallelMultiple, false);
assert.deepEqual(definitions_of("both"), ["Signal", "Signal", "Conditional"]);
assert.deepEqual([el("both").parallelMultiple, el("both").cancelActivity, el("both").attachedToRef], [true, false, el("confirm")]);
assert.deepEqual(el("both").eventDefinitions.slice(0, 2).map((d) => d.signalRef.name), ["ping", "pong"]);
assert.deepEqual(definitions_of("all_out"), ["Signal", "Message", "Escalation", "Error"]);
const [out_signal, out_message, out_escalation, out_error] = el("all_out").eventDefinitions;
assert.equal(out_signal.signalRef, definition("released").signalRef, "one signal, used by two events");
assert.equal(out_message.messageRef, definition("shipped").messageRef);
assert.equal(out_escalation.escalationRef, definition("warn").escalationRef);
assert.equal(out_error.errorRef, definition("bad").errorRef);
// What creates the item: a receive task, and an event-based gateway that waits for all its events.
assert.deepEqual([el("claim").$type, el("claim").instantiate, el("claim").messageRef.name], ["bpmn:ReceiveTask", true, "claim"]);
assert.equal(el("confirm").instantiate, false);
assert.deepEqual([el("ways_in").instantiate, el("ways_in").eventGatewayType], [true, "Parallel"]);
assert.deepEqual([el("wait").instantiate, el("wait").eventGatewayType], [false, "Exclusive"]);
// Timers by cron expression and by calendar month.
assert.equal(definition("monthly").timeCycle.body, "0 0 2 1 * ?");
assert.equal(definition("in_a_month").timeDuration.body, "P1M");
// Languages: Tracegate's own expressions name none, FEEL is named, and so is a scripting language.
const expression = (e) => [e.language, e.body];
assert.deepEqual(expression(el("e_built_pack").conditionExpression), [undefined, "=compile.ok"]);
assert.deepEqual(expression(el("e_size_either").conditionExpression), ["feel", "=total > 100"]);
assert.deepEqual(expression(el("e_size_in_a_month").conditionExpression), ["javascript", "total <= 100 && tags.includes('x')"]);
assert.deepEqual(expression(el("e_size_all_out").conditionExpression), ["feel", "total = null"]);
assert.equal(el("size").default.id, "e_size_stop");
assert.deepEqual(expression(el("both").eventDefinitions[2].condition), ["feel", "=stock < 0"]);
assert.deepEqual(expression(el("retry").loopCharacteristics.loopCondition), ["feel", "=tries < 3"]);
assert.deepEqual(expression(el("poll").loopCharacteristics.loopCondition), [undefined, "=not ready"]);
// A script that is one FEEL expression, and a decision kept in a DMN file of its own.
assert.deepEqual([el("sum").$type, el("sum").scriptFormat, el("sum").script], ["bpmn:ScriptTask", "feel", "sum(amounts)"]);
assert.equal(JSON.parse(el("sum").$attrs["tracegate:data"]).result_variable, "total");
const rate = JSON.parse(el("rate").$attrs["tracegate:data"]);
assert.deepEqual([el("rate").$type, rate.decision_ref, rate.result_variable, rate.map_decision_result], ["bpmn:BusinessRuleTask", "risk", "risk", "singleEntry"]);

// The picture: every element has a shape or an edge, and the sub-processes with inner steps are drawn open.
const plane = definitions.diagrams[0].plane.planeElement;
const drawn = new Set(plane.map((d) => d.bpmnElement.id));
for (const id of all.keys()) assert.ok(drawn.has(id), `${id} is drawn`);
const expanded = plane.filter((d) => d.isExpanded).map((d) => d.bpmnElement.id).sort();
assert.deepEqual(expanded, ["booking", "build", "on_cancel", "pack", "sort_out"]);

// And back in: the same diagram, apart from where things are drawn and the order of the lists.
const again = await call("POST", "/processes", { name: "Imported again", source: exported.source });
const shape = (graph) => ({
  nodes: graph.nodes.map(({ position, ...rest }) => rest).sort((a, b) => a.id.localeCompare(b.id)),
  edges: [...graph.edges].sort((a, b) => a.id.localeCompare(b.id)),
});
assert.deepEqual(shape(again.graph), shape(created.graph));
assert.deepEqual(again.import_warnings ?? [], [], "nothing to remark: every element is one Tracegate executes");
assert.deepEqual(again.resolved, created.resolved, "and it executes the same way");
for (const [id, performer] of [
  ["booking", "steps"], ["sort_out", "steps"], ["on_cancel", "steps"], ["probe", "worker"], ["route", "engine"], ["deadline", "timer"],
  ["either", "event"], ["size", "worker"], ["monthly", "timer"], ["in_a_month", "timer"],
]) {
  assert.equal(again.resolved[id].performer, performer, `${id} is performed by ${performer}`);
}

// A file of another tool, over REST: event definitions referred to by id, what Camunda 7 hands a
// called process and takes back (camunda:in, camunda:out), and scripts kept in files of their own,
// given with the import as `resources`.
const foreign = `<?xml version="1.0" encoding="UTF-8"?>
<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:camunda="http://camunda.org/schema/1.0/bpmn" id="D" targetNamespace="http://example.org/bpmn">
  <message id="m_claim" name="claim-from-afar" />
  <messageEventDefinition id="def_claim" messageRef="m_claim" />
  <timerEventDefinition id="def_soon"><timeDuration>PT1S</timeDuration></timerEventDefinition>
  <process id="claims" name="Claims from another tool" isExecutable="true">
    <startEvent id="filed" name="Filed"><eventDefinitionRef>def_claim</eventDefinitionRef></startEvent>
    <scriptTask id="weigh" name="Weigh" camunda:resource="classpath://org/acme/weigh.js" />
    <intermediateCatchEvent id="soon" name="Soon"><eventDefinitionRef>def_soon</eventDefinitionRef></intermediateCatchEvent>
    <exclusiveGateway id="heavy" name="Heavy?" default="f_light" />
    <callActivity id="assess" name="Assess" calledElement="Assessment (foreign)">
      <extensionElements>
        <camunda:in source="weight" target="kilos" />
        <camunda:in sourceExpression="\${weight * 2}" target="twice" />
        <camunda:out source="verdict" target="outcome" />
      </extensionElements>
    </callActivity>
    <userTask id="light" name="Light" />
    <userTask id="settle" name="Settle" />
    <sequenceFlow id="f1" sourceRef="filed" targetRef="weigh" />
    <sequenceFlow id="f2" sourceRef="weigh" targetRef="soon" />
    <sequenceFlow id="f3" sourceRef="soon" targetRef="heavy" />
    <sequenceFlow id="f_heavy" name="heavy" sourceRef="heavy" targetRef="assess"><conditionExpression xsi:type="tFormalExpression" language="javascript" camunda:resource="deployment://heavy.js" /></sequenceFlow>
    <sequenceFlow id="f_light" name="light" sourceRef="heavy" targetRef="light" />
    <sequenceFlow id="f4" sourceRef="assess" targetRef="settle" />
  </process>
</definitions>`;
const node_of = (p, id) => p.graph.nodes.find((n) => n.id === id) ?? assert.fail(`no node ${id}`);
const alone = await call("POST", "/processes", { source: foreign });
assert.equal(alone.import_warnings.length, 2, JSON.stringify(alone.import_warnings));
assert.ok(alone.import_warnings.some((w) => w.includes("The script of 'Weigh' is in the file 'classpath://org/acme/weigh.js', which was not given")));
assert.ok(alone.import_warnings.some((w) => w.includes("The condition of flow 'f_heavy' is in the file 'deployment://heavy.js', which was not given")));
await call("DELETE", `/processes/${alone.id}`);
await call("POST", "/processes", {
  source: "name: Assessment (foreign)\nnodes:\n  - { id: judge, kind: \"bpmn:task\", name: Judge, data: { set: { verdict: \"twice + kilos\" } } }\n",
});
const weigh = 'require("fs").writeFileSync(process.env.TG_OUTPUT, JSON.stringify({ weight: 21 }));\n';
const taken = await call("POST", "/processes", {
  source: foreign,
  resources: { "weigh.js": weigh, "deployment://heavy.js": "weight > 10 && execution.getVariable('weight') < 100" },
});
assert.deepEqual(taken.import_warnings ?? [], [], "with its files, nothing of the file is left to remark");
assert.deepEqual(node_of(taken, "filed").data, { event_type: "message", message: "claim-from-afar" });
assert.deepEqual(node_of(taken, "soon").data, { event_type: "timer", duration: "PT1S" });
assert.deepEqual(node_of(taken, "weigh").data, { task_type: "script", script: weigh, script_format: "javascript" });
assert.deepEqual(node_of(taken, "assess").data, {
  called_process: "Assessment (foreign)",
  input: { kilos: "weight", twice: "weight * 2" },
  output: { outcome: "verdict" },
});
const flow = taken.graph.edges.find((e) => e.id === "f_heavy");
assert.deepEqual([flow.condition, flow.data], ["weight > 10 && execution.getVariable('weight') < 100", { language: "javascript" }]);
// It runs on the server's worker: the message creates the item, the script weighs, the timer
// passes, the condition of the file picks the way, and the called process answers.
const sent = await call("POST", "/messages", { name: "claim-from-afar", item_name: "claim 1" });
const claim = sent.started.find((s) => s.process_id === taken.id)?.item_id ?? assert.fail(JSON.stringify(sent));
let seen;
for (let i = 0; i < 150; i++) {
  seen = await call("GET", `/items/${claim}`);
  if (seen.tracking.current.some((c) => c.node_id === "settle")) break;
  await new Promise((r) => setTimeout(r, 200));
}
assert.deepEqual(seen.tracking.current.map((c) => c.node_id), ["settle"], JSON.stringify(seen.tracking.problems ?? seen.tracking.actions));
assert.equal(seen.variables.outcome, 63);
assert.equal(seen.variables.kilos, undefined, "what the called process was handed stays there");
// Out again: standard BPMN that bpmn-moddle reads, with the definitions inside their events and the scripts in the file.
const back = await call("GET", `/processes/${taken.id}/source?format=bpmn`);
const read = await new BpmnModdle().fromXML(back.source);
assert.deepEqual(read.warnings.map((w) => w.message), []);
const flat = read.rootElement.rootElements.find((e) => e.$type === "bpmn:Process").flowElements;
assert.equal(flat.find((e) => e.id === "filed").eventDefinitions[0].messageRef.name, "claim-from-afar");
assert.equal(flat.find((e) => e.id === "weigh").script, weigh);
assert.ok(!back.source.includes("eventDefinitionRef") && !back.source.includes("classpath:"));

console.log(`bpmn: ${all.size} elements exported, read by bpmn-moddle without warnings, and imported back unchanged`);
console.log("bpmn: a file with referred event definitions, camunda:in/out and outside scripts imported with its files, and executed");

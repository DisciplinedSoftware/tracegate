//! BPMN 2.0 XML: what Tracegate writes comes back unchanged, and what other
//! tools write is read into something the engine executes.

use serde_json::{Value, json};
use tracegate::db::App;

fn run(app: &App, op: &str, input: Value) -> Value {
    app.run(op, input.clone(), "cli").unwrap_or_else(|e| panic!("{op} {input} failed: {e}"))
}

fn item(app: &App, id: &str) -> Value {
    run(app, "item_get", json!({ "item_id": id }))
}

fn names(list: &Value) -> Vec<String> {
    let mut out: Vec<String> = list.as_array().unwrap().iter().map(|v| v["node_name"].as_str().unwrap().to_string()).collect();
    out.sort();
    out
}

fn current(app: &App, id: &str) -> Vec<String> {
    names(&item(app, id)["tracking"]["current"])
}

fn close(app: &App, id: &str, node: &str) -> Value {
    run(app, "state_close", json!({ "item_id": id, "node_id": node, "actor": "test" }))
}

fn register(app: &App, process: &Value, name: &str, variables: Value) -> String {
    run(app, "item_create", json!({ "process_id": process["id"], "name": name, "variables": variables }))["id"]
        .as_str()
        .unwrap()
        .to_string()
}

fn ring(app: &App, item_id: &str, node_id: &str) -> usize {
    app.db
        .lock()
        .unwrap()
        .execute(
            "UPDATE jobs SET due_at = '2000-01-01T00:00:00.000Z' WHERE item_id = ?1 AND node_id = ?2 AND status = 'queued'",
            [item_id, node_id],
        )
        .unwrap();
    app.tick().unwrap()
}

fn node<'a>(p: &'a Value, id: &str) -> &'a Value {
    p["graph"]["nodes"].as_array().unwrap().iter().find(|n| n["id"] == id).unwrap_or_else(|| panic!("no node {id}"))
}

fn edge<'a>(p: &'a Value, id: &str) -> &'a Value {
    p["graph"]["edges"].as_array().unwrap().iter().find(|e| e["id"] == id).unwrap_or_else(|| panic!("no edge {id}"))
}

fn remarks(p: &Value) -> Vec<String> {
    p["import_warnings"].as_array().into_iter().flatten().map(|w| w.as_str().unwrap().to_string()).collect()
}

/// The graph without what a round trip may legitimately change: where things are drawn, and the
/// order of the lists (inner steps are written inside their sub-process).
fn shape(graph: &Value) -> Value {
    let mut nodes: Vec<Value> = graph["nodes"].as_array().unwrap().clone();
    for n in nodes.iter_mut() {
        n.as_object_mut().unwrap().remove("position");
    }
    nodes.sort_by_key(|n| n["id"].as_str().unwrap().to_string());
    let mut edges: Vec<Value> = graph["edges"].as_array().unwrap().clone();
    edges.sort_by_key(|e| e["id"].as_str().unwrap().to_string());
    json!({ "nodes": nodes, "edges": edges })
}

const HEAD: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:bpmndi="http://www.omg.org/spec/BPMN/20100524/DI" xmlns:dc="http://www.omg.org/spec/DD/20100524/DC" xmlns:camunda="http://camunda.org/schema/1.0/bpmn" xmlns:zeebe="http://camunda.org/schema/zeebe/1.0" id="Definitions_1" targetNamespace="http://example.org/bpmn">"#;

const EVERYTHING: &str = r#"
name: Everything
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
  - { id: legacy, kind: "bpmn:task", name: Legacy, data: { task_type: script, script: "println(\"a < b & c\")", script_format: groovy, interpreter: groovy -q }, run: { command: "", pool: jvm } }
  - { id: build, kind: "bpmn:subProcess", name: Build, description: Compile and package. }
  - { id: s, kind: "bpmn:startEvent", parent: build }
  - { id: compile, kind: "bpmn:task", name: Compile, parent: build, run: { command: "make", allow_failure: true } }
  - { id: built, kind: "bpmn:exclusiveGateway", name: "Built?", parent: build }
  - { id: pack, kind: "bpmn:subProcess", name: Package, parent: build }
  - { id: zip, kind: "bpmn:task", name: Zip, parent: pack }
  - { id: warn, kind: "bpmn:intermediateEvent", name: Running late, parent: build, auto_complete: true, data: { event_type: escalation, escalation: LATE } }
  - { id: good, kind: "bpmn:endEvent", parent: build }
  - { id: bad, kind: "bpmn:endEvent", name: Broken, parent: build, data: { event_type: error, error: BROKEN } }
  - { id: note, kind: "bpmn:textAnnotation", name: Mind the cache, parent: build }
  - { id: late, kind: "bpmn:boundaryEvent", name: Too late, attached_to: build, data: { event_type: timer, duration: 90m } }
  - { id: broke, kind: "bpmn:boundaryEvent", name: Broke, attached_to: build, data: { event_type: error, error: BROKEN } }
  - { id: heads_up, kind: "bpmn:boundaryEvent", name: Heads up, attached_to: build, data: { event_type: escalation, escalation: LATE, interrupting: false } }
  - { id: remark, kind: "bpmn:boundaryEvent", name: Remark, attached_to: build, data: { event_type: message, message: remark, correlation_key: "${order_id}", interrupting: false } }
  - { id: undo_build, kind: "bpmn:boundaryEvent", attached_to: build, data: { event_type: compensation } }
  - { id: clean, kind: "bpmn:task", name: Clean up, data: { for_compensation: true } }
  - { id: wait, kind: "bpmn:eventBasedGateway", name: "Paid in time?" }
  - { id: paid, kind: "bpmn:intermediateEvent", name: Payment, data: { event_type: message, message: payment, correlation_key: "${order_id}" } }
  - { id: timeout, kind: "bpmn:intermediateEvent", name: Two weeks, data: { event_type: timer, duration: 14d } }
  - { id: released, kind: "bpmn:intermediateEvent", name: Released, data: { event_type: signal, signal: release } }
  - { id: confirm, kind: "bpmn:task", name: Await confirmation, data: { task_type: receive, message: confirmed } }
  - { id: daily, kind: "bpmn:boundaryEvent", name: Thrice, attached_to: confirm, data: { event_type: timer, cycle: R3/10m, interrupting: false } }
  - { id: low, kind: "bpmn:boundaryEvent", name: Running low, attached_to: confirm, data: { event_type: conditional, condition: "stock < 0", interrupting: false } }
  - { id: tell, kind: "bpmn:task", name: Tell, data: { task_type: send, message: payment, ttl: 10m, split: all } }
  - { id: stock, kind: "bpmn:intermediateEvent", name: Stock is back, data: { event_type: conditional, condition: "stock > 0" } }
  - { id: deadline, kind: "bpmn:intermediateEvent", name: Launch day, data: { event_type: timer, date: "2030-01-01T09:00:00Z" } }
  - { id: port, kind: "bpmn:callActivity", name: Port module, data: { called_process: Port one module, input: { unit: module }, output: { ported: translate.ok }, multi_instance: { collection: modules, element: module } } }
  - { id: sign, kind: "bpmn:task", name: Sign, data: { task_type: user, multi_instance: { collection: reviewers, element: reviewer, sequential: true, completion_condition: "instances.completed >= 2" } } }
  - { id: poll, kind: "bpmn:task", name: Poll, data: { loop: { condition: "not ready", test_before: true, max: 5 } } }
  - { id: jump, kind: "bpmn:intermediateEvent", name: To the end, auto_complete: true, data: { event_type: link, link: finish } }
  - { id: land, kind: "bpmn:intermediateEvent", name: From anywhere, data: { event_type: link, link: finish } }
  - { id: undo, kind: "bpmn:intermediateEvent", name: Undo the build, auto_complete: true, data: { event_type: compensation, activity: build } }
  - { id: quorum, kind: "bpmn:complexGateway", name: Quorum, data: { activation_condition: "arrived >= 2", activation_count: 2 } }
  - { id: booking, kind: "bpmn:subProcess", name: Booking, data: { transaction: true } }
  - { id: reserve, kind: "bpmn:task", name: Reserve, parent: booking }
  - { id: void, kind: "bpmn:endEvent", name: Void, parent: booking, data: { event_type: cancel } }
  - { id: booking_cancelled, kind: "bpmn:boundaryEvent", name: Booking cancelled, attached_to: booking, data: { event_type: cancel } }
  - { id: sort_out, kind: "bpmn:subProcess", name: Sort out, data: { ad_hoc: true, completion_condition: sorted, cancel_remaining: false, activate: "['tidy']" } }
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
        - { event_type: message, message: word, correlation_key: "${order_id}" }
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
  - { from: size, to: in_a_month, name: small, condition: "total <= 100 && tags.includes('x')", data: { language: JavaScript } }
  - { from: size, to: all_out, name: odd, condition: "total = null", data: { language: feel } }
  - { from: size, to: stop, name: other }
  - { from: either, to: stop }
  - { from: in_a_month, to: stop }
  - { from: both, to: tell }
  - { from: placed, to: count }
  - { from: nightly, to: count }
  - { from: count, to: route }
  - { from: route, to: legacy }
  - { from: legacy, to: build }
  - { from: s, to: compile }
  - { from: compile, to: built }
  - { from: built, to: pack, name: "yes", condition: "compile.ok" }
  - { from: built, to: bad, name: "no" }
  - { from: pack, to: warn }
  - { from: warn, to: good }
  - { from: note, to: compile, kind: "bpmn:association" }
  - { from: build, to: wait }
  - { from: late, to: stop }
  - { from: broke, to: stop }
  - { from: heads_up, to: tell }
  - { from: remark, to: tell }
  - { from: tell, to: stop }
  - { from: undo_build, to: clean, kind: "bpmn:association", name: undoes }
  - { from: wait, to: paid }
  - { from: wait, to: timeout }
  - { from: wait, to: released }
  - { from: paid, to: confirm }
  - { from: timeout, to: stop }
  - { from: released, to: stop }
  - { from: confirm, to: stock }
  - { from: daily, to: tell }
  - { from: low, to: tell }
  - { from: stock, to: deadline }
  - { from: deadline, to: port }
  - { from: port, to: sign }
  - { from: sign, to: poll }
  - { from: poll, to: quorum }
  - { from: quorum, to: booking }
  - { from: reserve, to: void }
  - { from: booking_cancelled, to: stop }
  - { from: cancelled, to: refund }
  - { from: booking, to: sort_out }
  - { from: sort_out, to: jump }
  - { from: land, to: undo }
  - { from: undo, to: shipped }
"#;

/// One of each element, 56 flows, many of them to the same two nodes: the automatic layout
/// draws it tidily (no flow through a node, a name or a title, no two as one line, no name on
/// another), and what flows still cross are few and each marked by a hop.
#[test]
fn the_process_with_everything_is_drawn_tidily() {
    use tracegate::layout::{crossings, drawing, untidy};
    use tracegate::model::{Graph, ProcessSource};
    let source: ProcessSource = serde_yaml_ng::from_str(EVERYTHING).unwrap();
    let mut g = Graph { nodes: source.nodes, edges: source.edges };
    g.normalize().unwrap();
    assert_eq!(untidy(&g), Vec::<String>::new());
    let crossed = crossings(&g);
    // Tell lies within the ring that the gate 'Paid in time?', its event Released, Stop and the
    // main path draw around it, and the two boundary events of Build that send to Tell lie
    // outside: each of their flows has to cross that ring once. Each crosses a second flow
    // because the one from 'Two weeks' to Stop passes under Tell, where they arrive: the way over
    // Tell would cost a crossing elsewhere. Four crossings, where there were fourteen.
    assert_eq!(crossed.len(), 4, "{crossed:#?}");
    for c in &crossed {
        assert!(c.starts_with("heads_up -> tell crosses ") || c.starts_with("remark -> tell crosses "), "{c}");
    }
    let drawn = drawing(&g);
    assert_eq!(drawn.hops.values().map(Vec::len).sum::<usize>(), crossed.len(), "every crossing has its hop");
    // The names of the four boundary events of Build stand side by side, none cut.
    for id in ["late", "broke", "heads_up", "remark"] {
        assert_eq!(drawn.names[id].room, None, "the name of '{id}' is written in full: {:?}", drawn.names[id]);
    }
}

#[test]
fn every_executable_element_survives_export_and_import() {
    let app = App::temporary().unwrap();
    let original = run(&app, "process_create", json!({ "source": EVERYTHING }));
    let xml = run(&app, "process_export", json!({ "process_id": original["id"], "format": "bpmn" }))["source"]
        .as_str()
        .unwrap()
        .to_string();

    // The standard BPMN forms are there for other tools.
    for expected in [
        r#"isExecutable="true""#,
        r#"" name="order" />"#,
        r#"<bpmn:message id="Message_"#,
        r#"<bpmn:error id="Error_"#,
        r#"errorCode="BROKEN""#,
        r#"<bpmn:escalation id="Escalation_"#,
        r#"<bpmn:signal id="Signal_"#,
        r#"<bpmn:boundaryEvent id="late" name="Too late" attachedToRef="build""#,
        r#"<bpmn:boundaryEvent id="heads_up" name="Heads up" attachedToRef="build" cancelActivity="false""#,
        r#"<bpmn:timeDuration xsi:type="bpmn:tFormalExpression">PT5400S</bpmn:timeDuration>"#,
        r#"<bpmn:eventBasedGateway id="wait""#,
        r#"<bpmn:receiveTask id="confirm" name="Await confirmation" messageRef="Message_"#,
        r#"<bpmn:linkEventDefinition id="jump_def" name="finish" />"#,
        r#"<bpmn:condition xsi:type="bpmn:tFormalExpression">=stock &gt; 0</bpmn:condition>"#,
        r#"<bpmn:compensateEventDefinition id="undo_def" activityRef="build" />"#,
        r#"<bpmn:terminateEventDefinition id="stop_def" />"#,
        r#"calledElement="Port one module""#,
        r#"<bpmn:multiInstanceLoopCharacteristics id="port_multi" tracegate:collection="modules" tracegate:element="module" />"#,
        r#"<bpmn:multiInstanceLoopCharacteristics id="sign_multi" isSequential="true""#,
        r#"<bpmn:completionCondition xsi:type="bpmn:tFormalExpression">=instances.completed &gt;= 2</bpmn:completionCondition>"#,
        r#"<bpmn:standardLoopCharacteristics id="poll_loop" testBefore="true" loopMaximum="5">"#,
        r#"<bpmn:loopCondition xsi:type="bpmn:tFormalExpression">=not ready</bpmn:loopCondition>"#,
        r#"isForCompensation="true""#,
        r#"scriptFormat="tracegate""#,
        r#"scriptFormat="groovy""#,
        r#"<bpmn:script>println(&quot;a &lt; b &amp; c&quot;)</bpmn:script>"#,
        r#"<bpmn:transaction id="booking""#,
        r#"<bpmn:cancelEventDefinition id="void_def" />"#,
        r#"<bpmn:boundaryEvent id="booking_cancelled" name="Booking cancelled" attachedToRef="booking""#,
        r#"<bpmn:cancelEventDefinition id="booking_cancelled_def" />"#,
        r#"<bpmn:adHocSubProcess id="sort_out" name="Sort out" cancelRemainingInstances="false""#,
        r#"<bpmn:completionCondition xsi:type="bpmn:tFormalExpression">=sorted</bpmn:completionCondition>"#,
        r#"<bpmn:subProcess id="on_cancel" name="On cancel" triggeredByEvent="true""#,
        r#"<bpmn:startEvent id="cancelled" name="Cancelled" isInterrupting="false""#,
        r#"<bpmn:complexGateway id="quorum" name="Quorum""#,
        r#"<bpmn:activationCondition xsi:type="bpmn:tFormalExpression">=arrived &gt;= 2</bpmn:activationCondition>"#,
        r#"<bpmn:timeCycle xsi:type="bpmn:tFormalExpression">R/P1D</bpmn:timeCycle>"#,
        r#"<bpmn:timeCycle xsi:type="bpmn:tFormalExpression">R3/PT600S</bpmn:timeCycle>"#,
        r#"<bpmn:timeDate xsi:type="bpmn:tFormalExpression">2030-01-01T09:00:00Z</bpmn:timeDate>"#,
        r#"<bpmn:condition xsi:type="bpmn:tFormalExpression">=stock &lt; 0</bpmn:condition>"#,
        r#"<bpmn:businessRuleTask id="route" name="Route""#,
        r#"<bpmn:sendTask id="tell" name="Tell" messageRef="Message_"#,
        r#"<bpmndi:BPMNShape id="build_di" bpmnElement="build" isExpanded="true">"#,
        r#"<bpmn:association id="e_undo_build_clean" tracegate:name="undoes" sourceRef="undo_build" targetRef="clean" />"#,
        // An event with several definitions writes each of them, and says when it needs them all.
        r#"<bpmn:intermediateCatchEvent id="either" name="Word or an hour""#,
        r#"<bpmn:messageEventDefinition id="either_def_1" messageRef="Message_"#,
        r#"<bpmn:timerEventDefinition id="either_def_2">"#,
        r#"<bpmn:boundaryEvent id="both" name="Ping and pong" parallelMultiple="true" attachedToRef="confirm" cancelActivity="false""#,
        r#"<bpmn:signalEventDefinition id="both_def_2" signalRef="Signal_"#,
        r#"<bpmn:conditionalEventDefinition id="both_def_3">"#,
        r#"<bpmn:signalEventDefinition id="all_out_def_1" signalRef="Signal_"#,
        r#"<bpmn:messageEventDefinition id="all_out_def_2" messageRef="Message_"#,
        r#"<bpmn:escalationEventDefinition id="all_out_def_3" escalationRef="Escalation_"#,
        r#"<bpmn:errorEventDefinition id="all_out_def_4" errorRef="Error_"#,
        // What creates the item.
        r#"<bpmn:receiveTask id="claim" name="Receive claim" instantiate="true" messageRef="Message_"#,
        r#"<bpmn:eventBasedGateway id="ways_in" name="Ways in" instantiate="true" eventGatewayType="Parallel""#,
        // Timers by cron expression and by calendar month.
        r#"<bpmn:timeCycle xsi:type="bpmn:tFormalExpression">0 0 2 1 * ?</bpmn:timeCycle>"#,
        r#"<bpmn:timeDuration xsi:type="bpmn:tFormalExpression">P1M</bpmn:timeDuration>"#,
        // Languages: FEEL is named, Tracegate's own is not, a scripting language is named with the text as it stands.
        r#"<bpmn:condition xsi:type="bpmn:tFormalExpression" language="feel">=stock &lt; 0</bpmn:condition>"#,
        r#"<bpmn:loopCondition xsi:type="bpmn:tFormalExpression" language="feel">=tries &lt; 3</bpmn:loopCondition>"#,
        r#"<bpmn:conditionExpression xsi:type="bpmn:tFormalExpression" language="feel">=total &gt; 100</bpmn:conditionExpression>"#,
        r#"<bpmn:conditionExpression xsi:type="bpmn:tFormalExpression" language="javascript">total &lt;= 100 &amp;&amp; tags.includes('x')</bpmn:conditionExpression>"#,
        r#"<bpmn:conditionExpression xsi:type="bpmn:tFormalExpression" language="feel">total = null</bpmn:conditionExpression>"#,
        r#"<bpmn:conditionExpression xsi:type="bpmn:tFormalExpression">=compile.ok</bpmn:conditionExpression>"#,
        r#"<bpmn:scriptTask id="sum" name="Sum" scriptFormat="feel""#,
        r#"<bpmn:script>sum(amounts)</bpmn:script>"#,
        r#"<bpmn:businessRuleTask id="rate" name="Rate""#,
        r#"decision_ref&quot;:&quot;risk&quot;"#,
    ] {
        assert!(xml.contains(expected), "missing {expected} in\n{xml}");
    }
    // "payment" is one message, however many elements use it; so are the signal and the codes
    // that an event with several definitions shares with other events.
    assert_eq!(xml.matches(r#"name="payment""#).count(), 1);
    for once in
        [r#"name="ping" />"#, r#"name="pong" />"#, r#"name="release" />"#, r#"name="shipped" />"#, r#"errorCode="BROKEN""#]
    {
        assert_eq!(xml.matches(once).count(), 1, "{once}");
    }
    // Inner steps are written inside their sub-process, to any depth, with the flows between them.
    let build = &xml[xml.find(r#"<bpmn:subProcess id="build""#).unwrap()..xml.find(r#"<bpmn:boundaryEvent id="late""#).unwrap()];
    for inner in [
        r#"<bpmn:task id="compile""#,
        r#"<bpmn:subProcess id="pack""#,
        r#"<bpmn:task id="zip""#,
        r#"<bpmn:textAnnotation id="note""#,
        r#"id="e_built_pack""#,
        r#"id="e_note_compile""#,
    ] {
        assert!(build.contains(inner), "{inner} is not inside the sub-process:\n{build}");
    }
    assert!(!build.contains(r#"id="e_build_wait""#));

    let back = run(&app, "process_create", json!({ "name": "Copy", "source": xml }));
    assert_eq!(shape(&back["graph"]), shape(&original["graph"]));
    assert_eq!(back["description"], original["description"]);
    // Nothing to remark: every element is one Tracegate executes, and its own file says all it means.
    assert_eq!(remarks(&back), Vec::<String>::new());
    assert_eq!(back["resolved"], original["resolved"], "and it executes the same way");
    for (id, performer) in [
        ("booking", "steps"),
        ("sort_out", "steps"),
        ("on_cancel", "steps"),
        ("legacy", "worker"),
        ("route", "engine"),
        ("tell", "engine"),
        ("either", "event"),
        ("size", "worker"),
    ] {
        assert_eq!(back["resolved"][id]["performer"], performer, "{id}");
    }
    // The conditions come back in the language they were written in.
    assert_eq!(edge(&back, "e_size_either")["condition"], "=total > 100");
    assert_eq!(edge(&back, "e_size_in_a_month")["data"], json!({ "language": "JavaScript" }));
    assert_eq!(edge(&back, "e_size_all_out")["condition"], "total = null");
    assert_eq!(edge(&back, "e_built_pack")["condition"], "compile.ok");
    // And once more: what came back exports to the same file.
    let again = run(&app, "process_export", json!({ "process_id": back["id"], "format": "bpmn" }))["source"]
        .as_str()
        .unwrap()
        .to_string();
    let strip_ids = |x: &str, id: &str| {
        x.replace(&format!("Definitions_{id}"), "D")
            .replace(&format!("Process_{id}"), "P")
            .replace("name=\"Copy\"", "name=\"Everything\"")
    };
    let lines = |x: String| {
        let mut l: Vec<String> =
            x.lines().filter(|l| !l.contains("dc:Bounds") && !l.contains("di:waypoint")).map(str::to_string).collect();
        l.sort();
        l
    };
    assert_eq!(lines(strip_ids(&again, back["id"].as_str().unwrap())), lines(strip_ids(&xml, original["id"].as_str().unwrap())));
}

#[test]
fn tracegate_data_has_the_last_word_and_standard_elements_fill_the_rest() {
    let xml = format!(
        r#"{HEAD}
  <message id="M1" name="from-standard" />
  <process id="p" xmlns:tracegate="urn:tracegate:bpmn-extension:1.0">
    <intermediateCatchEvent id="both" tracegate:data="{{&quot;event_type&quot;:&quot;message&quot;,&quot;message&quot;:&quot;from-data&quot;,&quot;duration&quot;:&quot;1h&quot;}}">
      <messageEventDefinition messageRef="M1" />
    </intermediateCatchEvent>
    <intermediateCatchEvent id="standard_only"><messageEventDefinition messageRef="M1" /></intermediateCatchEvent>
    <boundaryEvent id="b" attachedToRef="t" cancelActivity="false" tracegate:data="{{&quot;event_type&quot;:&quot;timer&quot;,&quot;duration&quot;:&quot;90m&quot;}}">
      <timerEventDefinition><timeDuration>PT5400S</timeDuration></timerEventDefinition>
    </boundaryEvent>
    <userTask id="t" />
  </process>
</definitions>"#
    );
    let (source, remarks) = tracegate::bpmn::import(&xml).unwrap();
    assert!(remarks.is_empty(), "{remarks:?}");
    let data = |id: &str| serde_json::to_value(&source.nodes.iter().find(|n| n.id == id).unwrap().data).unwrap();
    assert_eq!(data("both"), json!({ "event_type": "message", "message": "from-data", "duration": "1h" }));
    assert_eq!(data("standard_only"), json!({ "event_type": "message", "message": "from-standard" }));
    // Tracegate's own spelling of the duration is kept; what only the standard element says is added.
    assert_eq!(data("b"), json!({ "event_type": "timer", "duration": "90m", "interrupting": false }));
}

const NESTED: &str = r#"
  <error id="Err_1" name="Build broken" errorCode="BROKEN" />
  <process id="Process_build" name="Build and ship" isExecutable="true">
    <startEvent id="start" />
    <subProcess id="build" name="Build">
      <startEvent id="s" />
      <userTask id="compile" name="Compile" />
      <exclusiveGateway id="ok" name="Built?" default="f_bad" />
      <subProcess id="pack" name="Package"><userTask id="zip" name="Zip" /></subProcess>
      <endEvent id="good" />
      <endEvent id="bad" name="Broken"><errorEventDefinition errorRef="Err_1" /></endEvent>
      <sequenceFlow id="f1" sourceRef="s" targetRef="compile" />
      <sequenceFlow id="f2" sourceRef="compile" targetRef="ok" />
      <sequenceFlow id="f_ok" name="yes" sourceRef="ok" targetRef="pack"><conditionExpression xsi:type="tFormalExpression">${passed}</conditionExpression></sequenceFlow>
      <sequenceFlow id="f_bad" name="no" sourceRef="ok" targetRef="bad"><conditionExpression xsi:type="tFormalExpression">=not(passed)</conditionExpression></sequenceFlow>
      <sequenceFlow id="f3" sourceRef="pack" targetRef="good" />
    </subProcess>
    <boundaryEvent id="late" name="Too late" attachedToRef="build"><timerEventDefinition><timeDuration>PT2H</timeDuration></timerEventDefinition></boundaryEvent>
    <boundaryEvent id="broke" name="Broke" attachedToRef="build"><errorEventDefinition errorRef="Err_1" /></boundaryEvent>
    <boundaryEvent id="nudge" name="Nudge" attachedToRef="build" cancelActivity="false"><timerEventDefinition><timeDuration>PT10M</timeDuration></timerEventDefinition></boundaryEvent>
    <boundaryEvent id="lost" name="Lost" attachedToRef="gone"><timerEventDefinition /></boundaryEvent>
    <userTask id="ship" name="Ship" />
    <userTask id="repair" name="Repair" />
    <userTask id="chase" name="Chase" />
    <userTask id="remind" name="Remind" />
    <sequenceFlow id="f4" sourceRef="start" targetRef="build" />
    <sequenceFlow id="f5" sourceRef="build" targetRef="ship" />
    <sequenceFlow id="f6" sourceRef="late" targetRef="chase" />
    <sequenceFlow id="f7" sourceRef="broke" targetRef="repair" />
    <sequenceFlow id="f8" sourceRef="nudge" targetRef="remind" />
  </process>
  <bpmndi:BPMNDiagram id="BPMNDiagram_1">
    <bpmndi:BPMNPlane id="BPMNPlane_1" bpmnElement="Process_build">
      <bpmndi:BPMNShape id="start_di" bpmnElement="start"><dc:Bounds x="100" y="232" width="36" height="36" /></bpmndi:BPMNShape>
      <bpmndi:BPMNShape id="build_di" bpmnElement="build" isExpanded="true"><dc:Bounds x="200" y="100" width="760" height="300" /></bpmndi:BPMNShape>
      <bpmndi:BPMNShape id="s_di" bpmnElement="s"><dc:Bounds x="240" y="232" width="36" height="36" /></bpmndi:BPMNShape>
      <bpmndi:BPMNShape id="compile_di" bpmnElement="compile"><dc:Bounds x="320" y="210" width="100" height="80" /></bpmndi:BPMNShape>
      <bpmndi:BPMNShape id="ok_di" bpmnElement="ok" isMarkerVisible="true"><dc:Bounds x="470" y="225" width="50" height="50" /></bpmndi:BPMNShape>
      <bpmndi:BPMNShape id="pack_di" bpmnElement="pack"><dc:Bounds x="570" y="210" width="100" height="80" /></bpmndi:BPMNShape>
      <bpmndi:BPMNShape id="good_di" bpmnElement="good"><dc:Bounds x="880" y="232" width="36" height="36" /></bpmndi:BPMNShape>
      <bpmndi:BPMNShape id="bad_di" bpmnElement="bad"><dc:Bounds x="570" y="332" width="36" height="36" /></bpmndi:BPMNShape>
      <bpmndi:BPMNShape id="late_di" bpmnElement="late"><dc:Bounds x="300" y="382" width="36" height="36" /></bpmndi:BPMNShape>
      <bpmndi:BPMNShape id="ship_di" bpmnElement="ship"><dc:Bounds x="1020" y="210" width="100" height="80" /></bpmndi:BPMNShape>
    </bpmndi:BPMNPlane>
  </bpmndi:BPMNDiagram>
</definitions>"#;

#[test]
fn a_nested_sub_process_with_boundary_events_from_another_tool_executes() {
    let app = App::temporary().unwrap();
    let p = run(&app, "process_create", json!({ "source": format!("{HEAD}{NESTED}") }));
    assert_eq!(p["name"], "Build and ship");
    // Structure: what is inside what, and what sits on what.
    assert_eq!(node(&p, "compile")["parent"], "build");
    assert_eq!(node(&p, "pack")["parent"], "build");
    assert_eq!(node(&p, "zip")["parent"], "pack");
    assert!(node(&p, "ship").get("parent").is_none());
    let late = node(&p, "late");
    assert_eq!((late["kind"].as_str(), late["attached_to"].as_str()), (Some("bpmn:boundaryEvent"), Some("build")));
    assert_eq!(late["data"], json!({ "event_type": "timer", "duration": "PT2H" }), "the duration is kept as it is written");
    assert!(late.get("parent").is_none(), "a boundary event lives where its sub-process lives");
    assert_eq!(node(&p, "nudge")["data"]["interrupting"], false);
    assert_eq!(node(&p, "broke")["data"], json!({ "event_type": "error", "error": "BROKEN" }));
    assert_eq!(node(&p, "bad")["data"]["error"], "BROKEN");
    // Conditions in the other tools' spellings; the default flow keeps none.
    assert_eq!(edge(&p, "f_ok")["condition"], "passed");
    assert!(edge(&p, "f_bad").get("condition").is_none());
    // The picture: the expanded sub-process keeps its frame, the inner steps their places.
    assert_eq!(node(&p, "build")["size"], json!({ "width": 760.0, "height": 300.0 }));
    assert_eq!(node(&p, "compile")["position"], json!({ "x": 320.0, "y": 210.0 }));
    // "pack" is drawn collapsed: its inner step had no place and was given one.
    assert!(node(&p, "zip")["position"].is_object());
    let said = remarks(&p);
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("Boundary event 'lost'"), "{said:?}");
    assert_eq!(p["resolved"]["build"]["performer"], "steps");
    assert_eq!(p["resolved"]["pack"]["performer"], "steps");

    // It runs. The build passes: through the inner sub-process and out.
    let id = register(&app, &p, "good one", json!({ "passed": true }));
    let now = item(&app, &id);
    assert_eq!(names(&now["tracking"]["current"]), ["Compile"]);
    assert_eq!(names(&now["tracking"]["inside"]), ["Build"]);
    assert_eq!(
        now["tracking"]["actions"][0]["boundaries"],
        json!([]),
        "the boundary events sit on the sub-process, not on the step"
    );
    let now = close(&app, &id, "compile");
    assert_eq!(names(&now["tracking"]["current"]), ["Zip"]);
    assert_eq!(names(&now["tracking"]["inside"]), ["Build", "Package"]);
    assert_eq!(names(&close(&app, &id, "zip")["tracking"]["current"]), ["Ship"]);
    assert_eq!(ring(&app, &id, "late"), 0, "the timers went with the sub-process");

    // The build fails: the error end event inside is caught on the border.
    let id = register(&app, &p, "bad one", json!({ "passed": false }));
    let now = close(&app, &id, "compile");
    assert_eq!(names(&now["tracking"]["current"]), ["Repair"]);
    assert!(now["tracking"]["inside"].as_array().unwrap().is_empty());

    // The timer that does not interrupt adds a path; the one that does takes the item out.
    let id = register(&app, &p, "slow one", json!({ "passed": true }));
    assert_eq!(ring(&app, &id, "nudge"), 1);
    assert_eq!(current(&app, &id), ["Compile", "Remind"]);
    assert_eq!(ring(&app, &id, "late"), 1);
    assert_eq!(current(&app, &id), ["Chase", "Remind"]);
    assert_eq!(item(&app, &id)["tracking"]["nodes"]["compile"]["interrupted"], 1);
}

const EVENT_GATE: &str = r#"
  <message id="M_order" name="order" />
  <message id="M_pay" name="payment">
    <extensionElements><zeebe:subscription correlationKey="=order_id" /></extensionElements>
  </message>
  <message id="M_done" name="done" />
  <signal id="S_stop" name="stop-all" />
  <process id="orders" name="Orders" isExecutable="true">
    <startEvent id="placed" name="Order placed"><messageEventDefinition messageRef="M_order" /></startEvent>
    <eventBasedGateway id="wait" name="Paid in time?" />
    <intermediateCatchEvent id="paid" name="Payment"><messageEventDefinition messageRef="M_pay" /></intermediateCatchEvent>
    <intermediateCatchEvent id="timeout" name="Two weeks"><timerEventDefinition><timeDuration xsi:type="tFormalExpression">P14D</timeDuration></timerEventDefinition></intermediateCatchEvent>
    <intermediateCatchEvent id="halt" name="Halt"><signalEventDefinition signalRef="S_stop" /></intermediateCatchEvent>
    <userTask id="ship" name="Ship" />
    <userTask id="remind" name="Remind" />
    <endEvent id="told" name="Told"><messageEventDefinition messageRef="M_done" /></endEvent>
    <endEvent id="over" />
    <sequenceFlow id="f1" sourceRef="placed" targetRef="wait" />
    <sequenceFlow id="f2" sourceRef="wait" targetRef="paid" />
    <sequenceFlow id="f3" sourceRef="wait" targetRef="timeout" />
    <sequenceFlow id="f4" sourceRef="wait" targetRef="halt" />
    <sequenceFlow id="f5" sourceRef="paid" targetRef="ship" />
    <sequenceFlow id="f6" sourceRef="timeout" targetRef="remind" />
    <sequenceFlow id="f7" sourceRef="ship" targetRef="told" />
    <sequenceFlow id="f8" sourceRef="remind" targetRef="over" />
    <sequenceFlow id="f9" sourceRef="halt" targetRef="over" />
  </process>
</definitions>"#;

#[test]
fn an_event_based_gateway_with_messages_from_another_tool_executes() {
    let app = App::temporary().unwrap();
    let p = run(&app, "process_create", json!({ "source": format!("{HEAD}{EVENT_GATE}") }));
    assert!(remarks(&p).is_empty(), "{:?}", remarks(&p));
    assert!(p["warnings"].as_array().unwrap().is_empty(), "{}", p["warnings"]);
    assert_eq!(node(&p, "wait")["kind"], "bpmn:eventBasedGateway");
    assert_eq!(node(&p, "placed")["data"], json!({ "event_type": "message", "message": "order" }));
    // The correlation key kept on the message by the other tool becomes the event's key.
    assert_eq!(
        node(&p, "paid")["data"],
        json!({ "event_type": "message", "message": "payment", "correlation_key": "${order_id}" })
    );
    assert_eq!(node(&p, "timeout")["data"]["duration"], "P14D");
    assert_eq!(node(&p, "halt")["data"]["signal"], "stop-all");
    assert_eq!(node(&p, "told")["data"]["message"], "done");

    // The message start event creates the items; the key sends the payment to the right one.
    let start = |n: i64| {
        run(
            &app,
            "message_publish",
            json!({ "name": "order", "item_name": format!("Order {n}"), "variables": { "order_id": n } }),
        )["started"][0]["item_id"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let (seven, eight) = (start(7), start(8));
    assert_eq!(current(&app, &seven), ["Paid in time?"]);
    assert_eq!(run(&app, "message_publish", json!({ "name": "payment", "key": "8" }))["received_by"]["item_name"], "Order 8");
    assert_eq!((current(&app, &seven), current(&app, &eight)), (vec!["Paid in time?".to_string()], vec!["Ship".to_string()]));
    assert_eq!(ring(&app, &eight, "timeout"), 0, "the timer lost and is gone");
    assert_eq!(close(&app, &eight, "ship")["status"], "completed");
    assert_eq!(ring(&app, &seven, "timeout"), 1);
    assert_eq!(current(&app, &seven), ["Remind"]);
}

#[test]
fn activities_from_another_tool_keep_what_makes_them_execute() {
    let app = App::temporary().unwrap();
    let xml = format!(
        r#"{HEAD}
 <message id="M_told" name="told" />
  <process id="p" name="Activities" isExecutable="true">
    <callActivity id="port" name="Port module" calledElement="port-one-module">
      <multiInstanceLoopCharacteristics camunda:collection="${{modules}}" camunda:elementVariable="module" />
    </callActivity>
    <userTask id="sign" name="Sign">
      <multiInstanceLoopCharacteristics isSequential="true">
        <loopCardinality xsi:type="tFormalExpression">3</loopCardinality>
        <completionCondition xsi:type="tFormalExpression">=instances.completed &gt;= 2</completionCondition>
      </multiInstanceLoopCharacteristics>
    </userTask>
    <userTask id="countersign" name="Countersign">
      <multiInstanceLoopCharacteristics camunda:collection="${{approvers}}" camunda:elementVariable="approver">
        <completionCondition xsi:type="tFormalExpression">${{instances.completed ge 2}}</completionCondition>
      </multiInstanceLoopCharacteristics>
    </userTask>
    <serviceTask id="each" name="Each">
      <multiInstanceLoopCharacteristics>
        <extensionElements><zeebe:loopCharacteristics inputCollection="=order.lines" inputElement="line" /></extensionElements>
      </multiInstanceLoopCharacteristics>
    </serviceTask>
    <userTask id="vague" name="Vague"><multiInstanceLoopCharacteristics /></userTask>
    <userTask id="poll" name="Poll">
      <standardLoopCharacteristics testBefore="true" loopMaximum="4"><loopCondition xsi:type="tFormalExpression">=not(ready)</loopCondition></standardLoopCharacteristics>
    </userTask>
    <scriptTask id="ours" name="Ours" scriptFormat="tracegate"><script>tries = tries + 1
done = tries == 3</script></scriptTask>
    <scriptTask id="theirs" name="Theirs" scriptFormat="javascript"><script>execution.setVariable("x", 1);</script></scriptTask>
    <userTask id="book" name="Book" />
    <boundaryEvent id="undo_book" attachedToRef="book"><compensateEventDefinition /></boundaryEvent>
    <userTask id="cancel" name="Cancel" isForCompensation="true" />
    <association id="a1" associationDirection="One" sourceRef="undo_book" targetRef="cancel" />
    <intermediateThrowEvent id="undo" name="Undo"><compensateEventDefinition activityRef="book" /></intermediateThrowEvent>
    <intermediateCatchEvent id="stock" name="Stock"><conditionalEventDefinition><condition xsi:type="tFormalExpression">${{stock &gt; 0}}</condition></conditionalEventDefinition></intermediateCatchEvent>
    <intermediateThrowEvent id="go" name="Go"><linkEventDefinition name="finish" /></intermediateThrowEvent>
    <intermediateCatchEvent id="land" name="Land"><linkEventDefinition name="finish" /></intermediateCatchEvent>
    <intermediateCatchEvent id="monthly" name="Monthly"><timerEventDefinition><timeCycle>R/P1M</timeCycle></timerEventDefinition></intermediateCatchEvent>
    <intermediateCatchEvent id="hourly" name="Hourly"><timerEventDefinition><timeCycle>R/PT1H</timeCycle></timerEventDefinition></intermediateCatchEvent>
    <intermediateCatchEvent id="launch" name="Launch"><timerEventDefinition><timeDate xsi:type="tFormalExpression">2030-01-01T09:00:00+01:00</timeDate></timerEventDefinition></intermediateCatchEvent>
    <complexGateway id="odd" name="Odd"><activationCondition xsi:type="tFormalExpression">${{arrived &gt;= 2}}</activationCondition></complexGateway>
    <businessRuleTask id="rules" name="Rules" camunda:decisionRef="discount" camunda:resultVariable="rate" camunda:mapDecisionResult="singleEntry" />
    <businessRuleTask id="rules8" name="Rules 8"><extensionElements><zeebe:calledDecision decisionId="risk" resultVariable="r" /></extensionElements></businessRuleTask>
    <scriptTask id="feel" name="Feel" scriptFormat="FEEL" camunda:resultVariable="c"><script>a + b</script></scriptTask>
    <scriptTask id="juel" name="Juel" scriptFormat="juel"><script>${{a + b}}</script></scriptTask>
    <sendTask id="tell" name="Tell" messageRef="M_told" />
    <sequenceFlow id="f1" sourceRef="book" targetRef="undo" />
  </process>
</definitions>"#
    );
    let p = run(&app, "process_create", json!({ "source": xml }));
    assert_eq!(
        node(&p, "port")["data"],
        json!({ "called_process": "port-one-module", "multi_instance": { "collection": "modules", "element": "module" } })
    );
    // What the file marks as FEEL (a leading '=') stays FEEL; JUEL is read as Tracegate's own.
    assert_eq!(
        node(&p, "sign")["data"]["multi_instance"],
        json!({ "collection": "3", "sequential": true, "completion_condition": "=instances.completed >= 2" })
    );
    assert_eq!(
        node(&p, "countersign")["data"]["multi_instance"],
        json!({ "collection": "approvers", "element": "approver", "completion_condition": "instances.completed ge 2" })
    );
    assert_eq!(node(&p, "each")["data"]["multi_instance"], json!({ "collection": "=order.lines", "element": "line" }));
    assert_eq!(node(&p, "vague")["data"]["multi_instance"], json!({ "collection": "" }));
    assert_eq!(node(&p, "poll")["data"]["loop"], json!({ "condition": "=not(ready)", "test_before": true, "max": 4 }));
    assert_eq!(node(&p, "ours")["data"], json!({ "task_type": "script", "set": { "tries": "tries + 1", "done": "tries == 3" } }));
    assert_eq!(node(&p, "theirs")["data"]["script"], "execution.setVariable(\"x\", 1);");
    assert_eq!(node(&p, "theirs")["data"]["script_format"], "javascript");
    assert!(node(&p, "theirs")["data"].get("set").is_none());
    assert_eq!(node(&p, "cancel")["data"]["for_compensation"], true);
    assert_eq!(node(&p, "undo_book")["data"], json!({ "event_type": "compensation" }));
    assert_eq!(edge(&p, "a1")["kind"], "bpmn:association");
    assert_eq!(node(&p, "undo")["data"], json!({ "event_type": "compensation", "activity": "book" }));
    assert_eq!(node(&p, "undo")["auto_complete"], true);
    assert_eq!(node(&p, "stock")["data"], json!({ "event_type": "conditional", "condition": "stock > 0" }));
    assert_eq!(node(&p, "go")["data"]["link"], "finish");
    assert_eq!(node(&p, "odd")["kind"], "bpmn:complexGateway");
    assert_eq!(node(&p, "odd")["data"], json!({ "activation_condition": "arrived >= 2" }));
    // Timers by cycle and by date are kept as written; the engine reads ISO 8601, months included.
    assert_eq!(node(&p, "hourly")["data"], json!({ "event_type": "timer", "cycle": "R/PT1H" }));
    assert_eq!(node(&p, "launch")["data"], json!({ "event_type": "timer", "date": "2030-01-01T09:00:00+01:00" }));
    assert_eq!(node(&p, "monthly")["data"], json!({ "event_type": "timer", "cycle": "R/P1M" }));
    // A decision is named by the other tools, in their own attributes, with where its result goes.
    // The decision itself lives in a DMN file that is stored on its own.
    assert_eq!(
        node(&p, "rules")["data"],
        json!({ "task_type": "businessRule", "decision_ref": "discount", "result_variable": "rate", "map_decision_result": "singleEntry" })
    );
    assert_eq!(
        node(&p, "rules8")["data"],
        json!({ "task_type": "businessRule", "decision_ref": "risk", "result_variable": "r" })
    );
    // A script in FEEL is one expression, worked out by the engine; its value goes to the result variable.
    assert_eq!(
        node(&p, "feel")["data"],
        json!({ "task_type": "script", "script_format": "feel", "script": "a + b", "result_variable": "c" })
    );
    assert_eq!(node(&p, "tell")["data"], json!({ "task_type": "send", "message": "told" }));
    let said = remarks(&p);
    for expected in [
        "'Vague' is multi-instance, but the file does not say over which list",
        "The script of 'Juel' is in juel, which no interpreter runs",
    ] {
        assert!(said.iter().any(|r| r.contains(expected)), "no remark '{expected}' in {said:?}");
    }
    assert_eq!(said.len(), 2, "{said:?}");
    assert_eq!(p["resolved"]["port"]["performer"], "process");
    assert_eq!(p["resolved"]["ours"]["performer"], "engine");
    // A script in a language is run by a worker, with the interpreter of that language.
    assert_eq!(p["resolved"]["theirs"]["performer"], "worker");
    assert_eq!(p["resolved"]["hourly"]["performer"], "timer");
    assert_eq!(p["resolved"]["launch"]["performer"], "timer");
    assert_eq!(p["resolved"]["tell"]["performer"], "engine");
    assert_eq!(p["resolved"]["monthly"]["performer"], "timer");

    // The imported settings are what the engine runs on: three signatures asked, two are enough;
    // then the compensation of "Book" by the action the association names.
    let small = format!(
        r#"{HEAD}
  <process id="p2" name="Sign and undo">
    <userTask id="book" name="Book" />
    <boundaryEvent id="undo_book" attachedToRef="book"><compensateEventDefinition /></boundaryEvent>
    <userTask id="cancel" name="Cancel booking" isForCompensation="true" />
    <association id="a1" sourceRef="undo_book" targetRef="cancel" />
    <userTask id="sign" name="Sign">
      <multiInstanceLoopCharacteristics isSequential="true">
        <loopCardinality>3</loopCardinality>
        <completionCondition>=instances.completed &gt;= 2</completionCondition>
      </multiInstanceLoopCharacteristics>
    </userTask>
    <scriptTask id="count" name="Count" scriptFormat="tracegate"><script>signed = sign.count</script></scriptTask>
    <intermediateThrowEvent id="undo" name="Undo"><compensateEventDefinition activityRef="book" /></intermediateThrowEvent>
    <userTask id="after" name="After" />
    <sequenceFlow id="f1" sourceRef="book" targetRef="sign" />
    <sequenceFlow id="f2" sourceRef="sign" targetRef="count" />
    <sequenceFlow id="f3" sourceRef="count" targetRef="undo" />
    <sequenceFlow id="f4" sourceRef="undo" targetRef="after" />
  </process>
</definitions>"#
    );
    let p = run(&app, "process_create", json!({ "source": small }));
    assert!(remarks(&p).is_empty(), "{:?}", remarks(&p));
    let id = register(&app, &p, "x", json!({}));
    assert_eq!(current(&app, &id), ["Book"], "the compensation action is not a start");
    close(&app, &id, "book");
    assert_eq!(item(&app, &id)["tracking"]["actions"][0]["instance"]["total"], 3);
    close(&app, &id, "sign");
    let now = close(&app, &id, "sign");
    assert_eq!(names(&now["tracking"]["current"]), ["Cancel booking"]);
    assert_eq!(now["variables"]["signed"], 2);
    assert_eq!(names(&close(&app, &id, "cancel")["tracking"]["current"]), ["After"]);
}

const BOOKING: &str = r#"
  <message id="M_q" name="question" />
  <process id="p" name="Booking" isExecutable="true">
    <startEvent id="start" />
    <transaction id="booking" name="Booking">
      <startEvent id="bs" />
      <userTask id="reserve" name="Reserve" />
      <boundaryEvent id="undo_reserve" attachedToRef="reserve"><compensateEventDefinition /></boundaryEvent>
      <userTask id="release" name="Release" isForCompensation="true" />
      <association id="a1" sourceRef="undo_reserve" targetRef="release" />
      <userTask id="pay" name="Pay" />
      <exclusiveGateway id="paid" name="Paid?" default="b_yes" />
      <endEvent id="done" />
      <endEvent id="failed" name="Payment failed"><cancelEventDefinition /></endEvent>
      <sequenceFlow id="b1" sourceRef="bs" targetRef="reserve" />
      <sequenceFlow id="b2" sourceRef="reserve" targetRef="pay" />
      <sequenceFlow id="b3" sourceRef="pay" targetRef="paid" />
      <sequenceFlow id="b_yes" name="yes" sourceRef="paid" targetRef="done" />
      <sequenceFlow id="b_no" name="no" sourceRef="paid" targetRef="failed"><conditionExpression xsi:type="tFormalExpression">${not paid_ok}</conditionExpression></sequenceFlow>
    </transaction>
    <boundaryEvent id="cancelled" name="Cancelled" attachedToRef="booking"><cancelEventDefinition /></boundaryEvent>
    <subProcess id="on_question" name="On question" triggeredByEvent="true">
      <startEvent id="asked" name="Asked" isInterrupting="false"><messageEventDefinition messageRef="M_q" /></startEvent>
      <userTask id="answer" name="Answer" />
      <sequenceFlow id="q1" sourceRef="asked" targetRef="answer" />
    </subProcess>
    <userTask id="ship" name="Ship" />
    <userTask id="apologise" name="Apologise" />
    <sequenceFlow id="f1" sourceRef="start" targetRef="booking" />
    <sequenceFlow id="f2" sourceRef="booking" targetRef="ship" />
    <sequenceFlow id="f3" sourceRef="cancelled" targetRef="apologise" />
  </process>
</definitions>"#;

#[test]
fn a_transaction_and_an_event_sub_process_from_another_tool_execute() {
    let app = App::temporary().unwrap();
    let p = run(&app, "process_create", json!({ "source": format!("{HEAD}{BOOKING}") }));
    assert!(remarks(&p).is_empty(), "{:?}", remarks(&p));
    assert!(p["warnings"].as_array().unwrap().is_empty(), "{}", p["warnings"]);
    assert_eq!(node(&p, "booking")["data"], json!({ "transaction": true }));
    assert_eq!(node(&p, "failed")["data"], json!({ "event_type": "cancel" }));
    assert_eq!(node(&p, "cancelled")["data"], json!({ "event_type": "cancel" }));
    assert_eq!(node(&p, "cancelled")["attached_to"], "booking");
    assert_eq!(node(&p, "on_question")["data"], json!({ "triggered_by_event": true }));
    assert_eq!(node(&p, "asked")["data"], json!({ "event_type": "message", "message": "question", "interrupting": false }));
    assert_eq!(node(&p, "answer")["parent"], "on_question");
    for scope in ["booking", "on_question"] {
        assert_eq!(p["resolved"][scope]["performer"], "steps", "{scope}");
    }

    // The payment fails: the reservation is undone, and the item leaves by the cancel boundary event.
    let id = register(&app, &p, "unlucky", json!({}));
    assert_eq!(current(&app, &id), ["Reserve"], "the event sub-process is not a start");
    // A question comes in: the event sub-process runs beside the booking, which goes on.
    assert_eq!(run(&app, "message_publish", json!({ "name": "question" }))["received_by"]["item_name"], "unlucky");
    assert_eq!(current(&app, &id), ["Answer", "Reserve"]);
    close(&app, &id, "reserve");
    assert_eq!(current(&app, &id), ["Answer", "Pay"]);
    let now =
        run(&app, "state_close", json!({ "item_id": id, "node_id": "pay", "actor": "test", "variables": { "paid_ok": false } }));
    assert_eq!(names(&now["tracking"]["current"]), ["Answer", "Release"], "what was completed in the transaction is undone");
    close(&app, &id, "release");
    assert_eq!(current(&app, &id), ["Answer", "Apologise"]);
    close(&app, &id, "answer");
    assert_eq!(close(&app, &id, "apologise")["status"], "completed");
    assert_eq!(
        run(&app, "message_publish", json!({ "name": "question" }))["delivered"],
        false,
        "nothing listens for a completed item"
    );

    // The payment succeeds: the transaction completes and nothing is undone.
    let id = register(&app, &p, "lucky", json!({}));
    close(&app, &id, "reserve");
    let now =
        run(&app, "state_close", json!({ "item_id": id, "node_id": "pay", "actor": "test", "variables": { "paid_ok": true } }));
    assert_eq!(names(&now["tracking"]["current"]), ["Ship"]);
    assert_eq!(close(&app, &id, "ship")["status"], "completed");

    // They go back out as what they are, and come back the same.
    let out =
        run(&app, "process_export", json!({ "process_id": p["id"], "format": "bpmn" }))["source"].as_str().unwrap().to_string();
    for expected in [
        "<bpmn:transaction id=\"booking\"",
        "</bpmn:transaction>",
        "<bpmn:cancelEventDefinition id=\"failed_def\" />",
        "<bpmn:cancelEventDefinition id=\"cancelled_def\" />",
        "<bpmn:subProcess id=\"on_question\" name=\"On question\" triggeredByEvent=\"true\"",
        "<bpmn:startEvent id=\"asked\" name=\"Asked\" isInterrupting=\"false\"",
    ] {
        assert!(out.contains(expected), "missing {expected} in\n{out}");
    }
    let again = run(&app, "process_create", json!({ "name": "again", "source": out }));
    assert_eq!(shape(&again["graph"]), shape(&p["graph"]));
    assert!(remarks(&again).is_empty(), "{:?}", remarks(&again));
}

const ODDS: &str = r#"
  <process id="p" name="Odds" isExecutable="true">
    <startEvent id="tick" name="Every morning"><timerEventDefinition><timeCycle xsi:type="tFormalExpression">R/P1D</timeCycle></timerEventDefinition></startEvent>
    <userTask id="prepare" name="Prepare" />
    <userTask id="a" name="A" />
    <userTask id="b" name="B" />
    <userTask id="c" name="C" />
    <complexGateway id="two" name="Two of three"><activationCondition xsi:type="tFormalExpression">=arrived &gt;= 2</activationCondition></complexGateway>
    <userTask id="review" name="Review" />
    <adHocSubProcess id="sort_out" name="Sort out" cancelRemainingInstances="false">
      <userTask id="file" name="File" />
      <userTask id="shred" name="Shred" />
      <completionCondition xsi:type="tFormalExpression">${sorted}</completionCondition>
    </adHocSubProcess>
    <boundaryEvent id="broke" name="Out of budget" attachedToRef="sort_out" cancelActivity="false"><conditionalEventDefinition><condition xsi:type="tFormalExpression">=budget &lt; 0</condition></conditionalEventDefinition></boundaryEvent>
    <userTask id="ask" name="Ask for more" />
    <intermediateCatchEvent id="launch" name="Launch day"><timerEventDefinition><timeDate>2030-01-01T09:00:00Z</timeDate></timerEventDefinition></intermediateCatchEvent>
    <endEvent id="end" />
    <sequenceFlow id="f1" sourceRef="tick" targetRef="prepare" />
    <sequenceFlow id="f2" sourceRef="prepare" targetRef="a" />
    <sequenceFlow id="f3" sourceRef="prepare" targetRef="b" />
    <sequenceFlow id="f4" sourceRef="prepare" targetRef="c" />
    <sequenceFlow id="f5" sourceRef="a" targetRef="two" />
    <sequenceFlow id="f6" sourceRef="b" targetRef="two" />
    <sequenceFlow id="f7" sourceRef="c" targetRef="two" />
    <sequenceFlow id="f8" sourceRef="two" targetRef="review" />
    <sequenceFlow id="f9" sourceRef="review" targetRef="sort_out" />
    <sequenceFlow id="f10" sourceRef="sort_out" targetRef="launch" />
    <sequenceFlow id="f11" sourceRef="launch" targetRef="end" />
    <sequenceFlow id="f12" sourceRef="broke" targetRef="ask" />
    <sequenceFlow id="f13" sourceRef="ask" targetRef="end" />
  </process>
</definitions>"#;

#[test]
fn implicit_splits_complex_gateways_ad_hoc_sub_processes_and_timers_from_another_tool() {
    let app = App::temporary().unwrap();
    let p = run(&app, "process_create", json!({ "source": format!("{HEAD}{ODDS}") }));
    // Several flows out of a task and no gate: BPMN takes them all, and so does the import.
    assert_eq!(node(&p, "prepare")["data"], json!({ "task_type": "user", "split": "all" }));
    assert!(node(&p, "a")["data"].get("split").is_none());
    let said = remarks(&p);
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("'Prepare' has several outgoing flows and no gate"), "{said:?}");
    assert_eq!(node(&p, "tick")["data"], json!({ "event_type": "timer", "cycle": "R/P1D" }));
    assert_eq!(node(&p, "two")["kind"], "bpmn:complexGateway");
    assert_eq!(node(&p, "two")["data"], json!({ "activation_condition": "=arrived >= 2" }));
    assert_eq!(
        node(&p, "sort_out")["data"],
        json!({ "ad_hoc": true, "completion_condition": "sorted", "cancel_remaining": false })
    );
    assert_eq!(node(&p, "file")["parent"], "sort_out");
    assert_eq!(
        node(&p, "broke")["data"],
        json!({ "event_type": "conditional", "condition": "=budget < 0", "interrupting": false })
    );
    assert_eq!(node(&p, "launch")["data"], json!({ "event_type": "timer", "date": "2030-01-01T09:00:00Z" }));
    assert_eq!(p["resolved"]["sort_out"]["performer"], "steps");
    assert_eq!(p["resolved"]["launch"]["performer"], "timer");
    let warnings: Vec<&str> = p["warnings"].as_array().unwrap().iter().map(|w| w.as_str().unwrap()).collect();
    assert!(warnings.is_empty(), "{warnings:?}");

    // It runs: the split takes all three flows, and the complex gate fires for the second arrival.
    let id = register(&app, &p, "x", json!({}));
    assert_eq!(current(&app, &id), ["Prepare"]);
    assert_eq!(names(&close(&app, &id, "prepare")["tracking"]["current"]), ["A", "B", "C"]);
    assert_eq!(names(&close(&app, &id, "a")["tracking"]["current"]), ["B", "C"]);
    assert_eq!(names(&close(&app, &id, "b")["tracking"]["current"]), ["C", "Review"]);
    assert_eq!(names(&close(&app, &id, "c")["tracking"]["current"]), ["Review"], "the third arrival is absorbed");
    // The ad-hoc sub-process starts nothing by itself: its steps are started from outside, in any order.
    let now = close(&app, &id, "review");
    assert!(now["tracking"]["current"].as_array().unwrap().is_empty());
    assert_eq!(names(&now["tracking"]["inside"]), ["Sort out"]);
    let now = run(&app, "step_start", json!({ "item_id": id, "node_id": "sort_out", "step": "file", "actor": "test" }));
    assert_eq!(names(&now["tracking"]["current"]), ["File"]);
    // The condition on its border becomes true: a path is added, the sub-process goes on.
    let now = run(&app, "item_update", json!({ "item_id": id, "variables": { "budget": -5 } }));
    assert_eq!(names(&now["tracking"]["current"]), ["Ask for more", "File"]);
    // Its completion condition holds once a step has ended: it completes, and the timer by date waits.
    let now =
        run(&app, "state_close", json!({ "item_id": id, "node_id": "file", "actor": "test", "variables": { "sorted": true } }));
    assert_eq!(names(&now["tracking"]["current"]), ["Ask for more", "Launch day"]);
    assert_eq!(ring(&app, &id, "launch"), 1);
    assert_eq!(close(&app, &id, "ask")["status"], "completed");

    // Out again in the standard forms, and back in unchanged, without the remark: the file is Tracegate's own now.
    let out =
        run(&app, "process_export", json!({ "process_id": p["id"], "format": "bpmn" }))["source"].as_str().unwrap().to_string();
    for expected in [
        r#"<bpmn:timeCycle xsi:type="bpmn:tFormalExpression">R/P1D</bpmn:timeCycle>"#,
        r#"<bpmn:timeDate xsi:type="bpmn:tFormalExpression">2030-01-01T09:00:00Z</bpmn:timeDate>"#,
        r#"<bpmn:complexGateway id="two" name="Two of three""#,
        r#"<bpmn:activationCondition xsi:type="bpmn:tFormalExpression" language="feel">=arrived &gt;= 2</bpmn:activationCondition>"#,
        r#"<bpmn:adHocSubProcess id="sort_out" name="Sort out" cancelRemainingInstances="false""#,
        r#"<bpmn:completionCondition xsi:type="bpmn:tFormalExpression">=sorted</bpmn:completionCondition>"#,
        r#"<bpmn:boundaryEvent id="broke" name="Out of budget" attachedToRef="sort_out" cancelActivity="false""#,
        r#"<bpmn:condition xsi:type="bpmn:tFormalExpression" language="feel">=budget &lt; 0</bpmn:condition>"#,
    ] {
        assert!(out.contains(expected), "missing {expected} in\n{out}");
    }
    let again = run(&app, "process_create", json!({ "name": "again", "source": out }));
    assert_eq!(shape(&again["graph"]), shape(&p["graph"]));
    assert!(remarks(&again).is_empty(), "{:?}", remarks(&again));

    // A flow marked as the default says a choice is meant: no implicit split there.
    let chosen = format!(
        r#"{HEAD}
  <process id="p2" name="Choice">
    <userTask id="t" name="T" default="d1" />
    <userTask id="x" name="X" />
    <userTask id="y" name="Y" />
    <sequenceFlow id="d1" sourceRef="t" targetRef="x" />
    <sequenceFlow id="d2" sourceRef="t" targetRef="y"><conditionExpression>=big</conditionExpression></sequenceFlow>
  </process>
</definitions>"#
    );
    let (source, remarks) = tracegate::bpmn::import(&chosen).unwrap();
    assert!(remarks.is_empty(), "{remarks:?}");
    assert!(source.nodes.iter().all(|n| n.data.get("split").is_none()));
}

#[test]
fn sub_processes_stored_before_they_were_executed_export_as_what_they_are() {
    let app = App::temporary().unwrap();
    let old = r#"
name: Old
nodes:
  - { id: booking, kind: "bpmn:subProcess", name: Booking, data: { not_executed: a transaction } }
  - { id: reserve, kind: "bpmn:task", name: Reserve, parent: booking }
  - { id: sort_out, kind: "bpmn:subProcess", name: Sort out, data: { not_executed: an ad-hoc sub-process } }
  - { id: tidy, kind: "bpmn:task", name: Tidy, parent: sort_out }
  - { id: on_cancel, kind: "bpmn:subProcess", name: On cancel, data: { not_executed: an event sub-process } }
  - { id: cancelled, kind: "bpmn:startEvent", name: Cancelled, parent: on_cancel, data: { event_type: message, message: cancel } }
edges:
  - { from: booking, to: sort_out }
"#;
    let p = run(&app, "process_create", json!({ "source": old }));
    assert_eq!(node(&p, "booking")["data"], json!({ "transaction": true }));
    assert_eq!(node(&p, "sort_out")["data"], json!({ "ad_hoc": true }));
    assert_eq!(node(&p, "on_cancel")["data"], json!({ "triggered_by_event": true }));
    let out =
        run(&app, "process_export", json!({ "process_id": p["id"], "format": "bpmn" }))["source"].as_str().unwrap().to_string();
    assert!(out.contains("<bpmn:transaction id=\"booking\""));
    assert!(out.contains("<bpmn:adHocSubProcess id=\"sort_out\""));
    assert!(out.contains("<bpmn:subProcess id=\"on_cancel\" name=\"On cancel\" triggeredByEvent=\"true\""));
    assert!(!out.contains("not_executed"));
}

// ------------------------------------------------- what the engine learned last

#[test]
fn a_line_sent_around_something_keeps_its_detour() {
    let app = App::temporary().unwrap();
    let p = run(
        &app,
        "process_create",
        json!({ "source": r#"
name: Detour
nodes:
  - { id: a, kind: "bpmn:task", name: A, position: { x: 100, y: 100 } }
  - { id: b, kind: "bpmn:task", name: B, position: { x: 500, y: 100 } }
  - { id: lane, kind: "bpmn:lane", name: Lane, position: { x: 40, y: 40 }, size: { width: 700, height: 300 } }
  - { id: other, kind: "bpmn:lane", name: Other, position: { x: 40, y: 340 }, size: { width: 700, height: 200 }, data: { pool: true } }
  - { id: c, kind: "bpmn:task", name: C, position: { x: 500, y: 400 } }
edges:
  - { id: around, from: a, to: b, source_handle: bottom, target_handle: bottom, data: { detour: 75.0 } }
  - { id: note, from: a, to: c, kind: "bpmn:messageFlow", source_handle: bottom, target_handle: bottom, data: { detour: 60.0 } }
"# }),
    );
    assert_eq!(edge(&p, "around")["data"], json!({ "detour": 75.0 }), "sides set by hand are left alone, and so is their detour");
    let xml =
        run(&app, "process_export", json!({ "process_id": p["id"], "format": "bpmn" }))["source"].as_str().unwrap().to_string();
    // The waypoints run 75 below the lower edge of the two tasks (y = 100 + 70).
    let drawn = &xml[xml.find(r#"<bpmndi:BPMNEdge id="around_di""#).unwrap()..];
    let drawn = &drawn[..drawn.find("</bpmndi:BPMNEdge>").unwrap()];
    assert_eq!(drawn.matches(r#"y="245""#).count(), 2, "{drawn}");
    assert!(
        xml.contains(
            r#"<bpmn:messageFlow id="note" name="" sourceRef="a" targetRef="c" tracegate:data="{&quot;detour&quot;:60.0}" />"#
        ),
        "{xml}"
    );
    let back = run(&app, "process_create", json!({ "name": "Back", "source": xml }));
    assert_eq!(shape(&back["graph"]), shape(&p["graph"]));
    assert_eq!(edge(&back, "around")["data"], json!({ "detour": 75.0 }));
    assert_eq!(edge(&back, "note")["data"], json!({ "detour": 60.0 }));
}

/// The way Camunda 7 writes things: JUEL in `${ }`, conditions in a scripting language named by
/// `language`, a decision named by `camunda:decisionRef`, mappings in `camunda:inputOutput`.
const SEVEN: &str = r##"
  <process id="seven" name="Seven" isExecutable="true">
    <startEvent id="start" />
    <userTask id="fill" name="Fill">
      <extensionElements>
        <camunda:inputOutput>
          <camunda:inputParameter name="limit">${amount * 2}</camunda:inputParameter>
          <camunda:inputParameter name="mode">strict</camunda:inputParameter>
          <camunda:inputParameter name="parts"><camunda:list><camunda:value>a</camunda:value></camunda:list></camunda:inputParameter>
          <camunda:outputParameter name="checked">#{limit gt 10 and mode eq 'strict'}</camunda:outputParameter>
        </camunda:inputOutput>
      </extensionElements>
    </userTask>
    <exclusiveGateway id="size" name="Size?" default="f_other" />
    <userTask id="big" name="Big" />
    <userTask id="small" name="Small" />
    <userTask id="other" name="Other" />
    <businessRuleTask id="rate" name="Rate" camunda:decisionRef="risk" camunda:resultVariable="risk" camunda:mapDecisionResult="singleEntry" />
    <exclusiveGateway id="kind" name="Kind?" default="k_no" />
    <userTask id="yes" name="Yes" />
    <userTask id="no" name="No" />
    <sequenceFlow id="f1" sourceRef="start" targetRef="fill" />
    <sequenceFlow id="f2" sourceRef="fill" targetRef="size" />
    <sequenceFlow id="f_big" name="big" sourceRef="size" targetRef="big"><conditionExpression xsi:type="tFormalExpression">${amount gt 100 and not empty tags}</conditionExpression></sequenceFlow>
    <sequenceFlow id="f_small" name="small" sourceRef="size" targetRef="small"><conditionExpression xsi:type="tFormalExpression" language="javascript">amount &lt;= 100 &amp;&amp; tags.length == 0</conditionExpression></sequenceFlow>
    <sequenceFlow id="f_other" name="other" sourceRef="size" targetRef="other" />
    <sequenceFlow id="f3" sourceRef="big" targetRef="rate" />
    <sequenceFlow id="f4" sourceRef="rate" targetRef="kind" />
    <sequenceFlow id="k_yes" name="yes" sourceRef="kind" targetRef="yes"><conditionExpression xsi:type="tFormalExpression" language="http://www.w3.org/1999/XPath">/risk = 'high'</conditionExpression></sequenceFlow>
    <sequenceFlow id="k_no" name="no" sourceRef="kind" targetRef="no" />
  </process>
</definitions>"##;

#[test]
fn a_file_in_the_style_of_camunda_7_keeps_its_languages_and_executes() {
    let app = App::temporary().unwrap();
    let p = run(&app, "process_create", json!({ "source": format!("{HEAD}{SEVEN}") }));
    // JUEL is read as Tracegate's own language, which knows its operators.
    assert_eq!(edge(&p, "f_big")["condition"], "amount gt 100 and not empty tags");
    assert!(edge(&p, "f_big").get("data").is_none());
    // A condition in a scripting language keeps its text and names its language: a worker evaluates it.
    assert_eq!(edge(&p, "f_small")["condition"], "amount <= 100 && tags.length == 0");
    assert_eq!(edge(&p, "f_small")["data"], json!({ "language": "javascript" }));
    assert_eq!(edge(&p, "k_yes")["data"], json!({ "language": "xpath" }));
    assert_eq!(p["resolved"]["size"]["performer"], "worker");
    // Mappings: an expression, or a text as it stands; a list is not one expression.
    assert_eq!(
        node(&p, "fill")["data"],
        json!({
            "task_type": "user",
            "input": { "limit": "amount * 2", "mode": "'strict'" },
            "output": { "checked": "limit gt 10 and mode eq 'strict'" },
        })
    );
    assert_eq!(
        node(&p, "rate")["data"],
        json!({ "task_type": "businessRule", "decision_ref": "risk", "result_variable": "risk", "map_decision_result": "singleEntry" })
    );
    let said = remarks(&p);
    assert_eq!(said.len(), 2, "{said:?}");
    assert!(said.iter().any(|r| r.contains("mappings of 'Fill', 'parts' could not be taken over")), "{said:?}");
    assert!(
        said.iter().any(|r| r.contains("The condition of flow 'k_yes' is written in 'xpath', which is not evaluated")),
        "{said:?}"
    );

    // It runs: the mappings are worked out, a worker is asked for the scripted condition, and the
    // JUEL one picks the way.
    let id = register(&app, &p, "x", json!({ "amount": 250, "tags": ["x"] }));
    let now = close(&app, &id, "fill");
    assert_eq!(now["variables"]["checked"], true);
    assert!(now["variables"].get("limit").is_none(), "an input is the action's own variable");
    assert_eq!(names(&now["tracking"]["current"]), ["Size?"]);
    let job = run(&app, "job_claim", json!({ "worker": "w" }))["job"].clone();
    assert_eq!(job["spec"]["env"]["TG_CONDITIONS"], json!(r#"{"f_small":"amount <= 100 && tags.length == 0"}"#));
    run(
        &app,
        "job_complete",
        json!({ "job_id": job["id"], "token": job["token"], "exit_code": 0, "output": { "f_small": false } }),
    );
    assert_eq!(current(&app, &id), ["Big"]);

    // Out again and back: each condition in its language, named the way Camunda 7 names it.
    let out =
        run(&app, "process_export", json!({ "process_id": p["id"], "format": "bpmn" }))["source"].as_str().unwrap().to_string();
    for expected in [
        r#"<bpmn:conditionExpression xsi:type="bpmn:tFormalExpression">=amount gt 100 and not empty tags</bpmn:conditionExpression>"#,
        r#"<bpmn:conditionExpression xsi:type="bpmn:tFormalExpression" language="javascript">amount &lt;= 100 &amp;&amp; tags.length == 0</bpmn:conditionExpression>"#,
        r#"<bpmn:conditionExpression xsi:type="bpmn:tFormalExpression" language="xpath">/risk = 'high'</bpmn:conditionExpression>"#,
    ] {
        assert!(out.contains(expected), "missing {expected} in\n{out}");
    }
    let again = run(&app, "process_create", json!({ "name": "again", "source": out }));
    assert_eq!(shape(&again["graph"]), shape(&p["graph"]));
    assert!(remarks(&again).is_empty(), "{:?}", remarks(&again));
}

/// The way Camunda 8 writes things: FEEL with a leading `=`, a script task that is one FEEL
/// expression, a called decision, mappings in `zeebe:ioMapping`, a cron timer; and from BPMN
/// itself: a start event with several definitions, a receive task and an event-based gateway
/// that create the item.
const EIGHT: &str = r##"
  <message id="M_mail" name="mail" />
  <message id="M_claim" name="claim"><extensionElements><zeebe:subscription correlationKey="=claim_id" /></extensionElements></message>
  <message id="M_form" name="form" />
  <message id="M_fee" name="fee"><extensionElements><zeebe:subscription correlationKey="=form_id" /></extensionElements></message>
  <signal id="S_alarm" name="alarm" />
  <process id="eight" name="Eight" isExecutable="true">
    <startEvent id="begin" name="Mail, alarm or office hours">
      <messageEventDefinition messageRef="M_mail" />
      <signalEventDefinition signalRef="S_alarm" />
      <timerEventDefinition><timeCycle xsi:type="tFormalExpression">0 0 9-17 * * MON-FRI</timeCycle></timerEventDefinition>
    </startEvent>
    <receiveTask id="receive" name="Receive claim" instantiate="true" messageRef="M_claim" />
    <eventBasedGateway id="ways" name="Ways in" instantiate="true" eventGatewayType="Parallel" />
    <intermediateCatchEvent id="form" name="Form"><messageEventDefinition messageRef="M_form" /></intermediateCatchEvent>
    <intermediateCatchEvent id="fee" name="Fee"><messageEventDefinition messageRef="M_fee" /></intermediateCatchEvent>
    <userTask id="sort" name="Sort" />
    <boundaryEvent id="both" name="Paid and warm" attachedToRef="sort" cancelActivity="false" parallelMultiple="true">
      <signalEventDefinition signalRef="S_alarm" />
      <conditionalEventDefinition><condition xsi:type="tFormalExpression">=temperature &gt; 20</condition></conditionalEventDefinition>
    </boundaryEvent>
    <userTask id="note" name="Note" />
    <intermediateCatchEvent id="soon" name="In a month"><timerEventDefinition><timeDuration xsi:type="tFormalExpression">=duration("P1M")</timeDuration></timerEventDefinition></intermediateCatchEvent>
    <intermediateCatchEvent id="thrice" name="Thrice"><timerEventDefinition><timeCycle xsi:type="tFormalExpression">=cycle(3, duration("PT1H"))</timeCycle></timerEventDefinition></intermediateCatchEvent>
    <intermediateCatchEvent id="quoted" name="Quoted"><timerEventDefinition><timeDate xsi:type="tFormalExpression">="2030-01-01T09:00:00Z"</timeDate></timerEventDefinition></intermediateCatchEvent>
    <scriptTask id="sum" name="Sum"><extensionElements><zeebe:script expression="=sum(amounts)" resultVariable="total" /></extensionElements></scriptTask>
    <businessRuleTask id="rate" name="Rate"><extensionElements><zeebe:calledDecision decisionId="risk" resultVariable="risk" /></extensionElements></businessRuleTask>
    <serviceTask id="charge" name="Charge">
      <extensionElements>
        <zeebe:taskDefinition type="charge" />
        <zeebe:ioMapping>
          <zeebe:input source="=total * 1.2" target="gross" />
          <zeebe:input source="EUR" target="currency" />
          <zeebe:output source="=receipt.id" target="receipt_id" />
          <zeebe:output source="=receipt" target="order.receipt" />
        </zeebe:ioMapping>
      </extensionElements>
    </serviceTask>
    <callActivity id="ship" name="Ship">
      <extensionElements>
        <zeebe:calledElement processId="shipping" propagateAllChildVariables="false" />
        <zeebe:ioMapping><zeebe:input source="=order" target="order" /><zeebe:output source="=tracking" target="tracking" /></zeebe:ioMapping>
      </extensionElements>
    </callActivity>
    <callActivity id="bill" name="Bill">
      <extensionElements>
        <zeebe:calledElement processId="billing" propagateAllParentVariables="false" />
        <zeebe:ioMapping><zeebe:input source="=order" target="order" /></zeebe:ioMapping>
      </extensionElements>
    </callActivity>
    <exclusiveGateway id="size" name="Size?" default="f_small" />
    <endEvent id="big" />
    <endEvent id="small" />
    <sequenceFlow id="f1" sourceRef="begin" targetRef="sort" />
    <sequenceFlow id="f2" sourceRef="receive" targetRef="sort" />
    <sequenceFlow id="f3" sourceRef="ways" targetRef="form" />
    <sequenceFlow id="f4" sourceRef="ways" targetRef="fee" />
    <sequenceFlow id="f5" sourceRef="form" targetRef="sort" />
    <sequenceFlow id="f6" sourceRef="fee" targetRef="note" />
    <sequenceFlow id="f7" sourceRef="both" targetRef="note" />
    <sequenceFlow id="f8" sourceRef="sum" targetRef="rate" />
    <sequenceFlow id="f9" sourceRef="rate" targetRef="size" />
    <sequenceFlow id="f_big" name="big" sourceRef="size" targetRef="big"><conditionExpression xsi:type="tFormalExpression">=total &gt; 100 and risk != "low"</conditionExpression></sequenceFlow>
    <sequenceFlow id="f_small" name="small" sourceRef="size" targetRef="small" />
  </process>
</definitions>"##;

#[test]
fn a_file_in_the_style_of_camunda_8_keeps_feel_and_what_creates_the_item() {
    let app = App::temporary().unwrap();
    let p = run(&app, "process_create", json!({ "source": format!("{HEAD}{EIGHT}") }));
    // Several event definitions: one entry each, in the order of the file.
    assert_eq!(
        node(&p, "begin")["data"],
        json!({ "events": [
            { "event_type": "message", "message": "mail" },
            { "event_type": "signal", "signal": "alarm" },
            { "event_type": "timer", "cycle": "0 0 9-17 * * MON-FRI" },
        ] })
    );
    assert_eq!(
        node(&p, "both")["data"],
        json!({
            "parallel": true,
            "interrupting": false,
            "events": [{ "event_type": "signal", "signal": "alarm" }, { "event_type": "conditional", "condition": "=temperature > 20" }],
        })
    );
    assert_eq!(
        node(&p, "receive")["data"],
        json!({ "task_type": "receive", "message": "claim", "correlation_key": "${claim_id}", "instantiate": true })
    );
    assert_eq!(node(&p, "ways")["data"], json!({ "instantiate": true, "event_gate_type": "parallel" }));
    // Timers written as FEEL: the time itself is kept.
    assert_eq!(node(&p, "soon")["data"], json!({ "event_type": "timer", "duration": "P1M" }));
    assert_eq!(node(&p, "thrice")["data"], json!({ "event_type": "timer", "cycle": "R3/PT1H" }));
    assert_eq!(node(&p, "quoted")["data"], json!({ "event_type": "timer", "date": "2030-01-01T09:00:00Z" }));
    // FEEL stays FEEL: it keeps its leading '='.
    assert_eq!(edge(&p, "f_big")["condition"], "=total > 100 and risk != \"low\"");
    assert!(edge(&p, "f_small").get("condition").is_none());
    assert_eq!(
        node(&p, "sum")["data"],
        json!({ "task_type": "script", "script_format": "feel", "script": "sum(amounts)", "result_variable": "total" })
    );
    assert_eq!(
        node(&p, "rate")["data"],
        json!({ "task_type": "businessRule", "decision_ref": "risk", "result_variable": "risk" })
    );
    assert_eq!(
        node(&p, "charge")["data"],
        json!({
            "task_type": "service",
            "input": { "gross": "=total * 1.2", "currency": "'EUR'" },
            "output": { "receipt_id": "=receipt.id" },
        })
    );
    // A called process that gets everything and its inputs in addition does so here; one that gets
    // only its inputs does too, and hands back everything it set, having no outputs to name.
    assert_eq!(
        node(&p, "ship")["data"],
        json!({ "called_process": "shipping", "input": { "order": "=order" }, "input_all": true, "output": { "tracking": "=tracking" } })
    );
    assert_eq!(
        node(&p, "bill")["data"],
        json!({ "called_process": "billing", "input": { "order": "=order" }, "output_all": true })
    );
    let said = remarks(&p);
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said.iter().any(|r| r.contains("mappings of 'Charge', 'order.receipt' could not be taken over")), "{said:?}");
    assert_eq!(p["resolved"]["begin"]["performer"], "event");

    // What creates an item does: either definition of the start event, the receive task, and
    // the events after the gate once both have come.
    let started =
        |sent: Value| sent["started"][0]["item_id"].as_str().unwrap_or_else(|| panic!("nothing started: {sent}")).to_string();
    let by_mail = started(run(&app, "message_publish", json!({ "name": "mail", "item_name": "letter" })));
    assert_eq!(current(&app, &by_mail), ["Sort"]);
    let alarmed = run(&app, "signal_publish", json!({ "name": "alarm" }));
    assert_eq!(alarmed["started"].as_array().unwrap().len(), 1, "{alarmed}");
    let by_claim =
        started(run(&app, "message_publish", json!({ "name": "claim", "item_name": "c-1", "variables": { "claim_id": 7 } })));
    assert_eq!(current(&app, &by_claim), ["Sort"]);
    let form = run(&app, "message_publish", json!({ "name": "form", "variables": { "form_id": "f-1" } }));
    assert_eq!(form["remembered"][0]["node_id"], "ways", "the gate remembers the form until the fee has come: {form}");
    let by_form = started(run(&app, "message_publish", json!({ "name": "fee", "key": "f-1", "item_name": "f-1" })));
    assert_eq!(current(&app, &by_form), ["Note", "Sort"]);
    assert_eq!(item(&app, &by_form)["variables"]["form_id"], "f-1");
    // The office-hours timer of the start event is on the schedule.
    let due: String = app
        .db
        .lock()
        .unwrap()
        .query_row("SELECT due_at FROM schedules WHERE process_id = ?1 AND node_id = 'begin'", [p["id"].as_str().unwrap()], |r| {
            r.get(0)
        })
        .unwrap();
    assert!(due.ends_with(":00:00.000Z"), "{due}");

    // Out again: the standard forms for other tools, FEEL named as FEEL; and back in unchanged.
    let out =
        run(&app, "process_export", json!({ "process_id": p["id"], "format": "bpmn" }))["source"].as_str().unwrap().to_string();
    for expected in [
        r#"<bpmn:messageEventDefinition id="begin_def_1" messageRef="Message_"#,
        r#"<bpmn:signalEventDefinition id="begin_def_2" signalRef="Signal_"#,
        r#"<bpmn:timeCycle xsi:type="bpmn:tFormalExpression">0 0 9-17 * * MON-FRI</bpmn:timeCycle>"#,
        r#"<bpmn:boundaryEvent id="both" name="Paid and warm" parallelMultiple="true" attachedToRef="sort" cancelActivity="false""#,
        r#"<bpmn:condition xsi:type="bpmn:tFormalExpression" language="feel">=temperature &gt; 20</bpmn:condition>"#,
        r#"<bpmn:receiveTask id="receive" name="Receive claim" instantiate="true" messageRef="Message_"#,
        r#"<bpmn:eventBasedGateway id="ways" name="Ways in" instantiate="true" eventGatewayType="Parallel""#,
        r#"<bpmn:timeDuration xsi:type="bpmn:tFormalExpression">P1M</bpmn:timeDuration>"#,
        r#"<bpmn:timeCycle xsi:type="bpmn:tFormalExpression">R3/PT1H</bpmn:timeCycle>"#,
        r#"<bpmn:conditionExpression xsi:type="bpmn:tFormalExpression" language="feel">=total &gt; 100 and risk != &quot;low&quot;</bpmn:conditionExpression>"#,
        r#"<bpmn:scriptTask id="sum" name="Sum" scriptFormat="feel""#,
        r#"<bpmn:script>sum(amounts)</bpmn:script>"#,
        r#"<bpmn:callActivity id="ship" name="Ship" calledElement="shipping""#,
    ] {
        assert!(out.contains(expected), "missing {expected} in\n{out}");
    }
    assert_eq!(out.matches(r#"name="alarm" />"#).count(), 1, "one signal, used by two events");
    let again = run(&app, "process_create", json!({ "name": "again", "source": out }));
    assert_eq!(shape(&again["graph"]), shape(&p["graph"]));
    assert!(remarks(&again).is_empty(), "{:?}", remarks(&again));
}

#[test]
fn expressions_say_their_language_whoever_wrote_the_file() {
    // A file of another tool whose expressions are FEEL unless they say otherwise.
    let xml = format!(
        r#"{}
  <process id="p" name="Languages">
    <exclusiveGateway id="g" name="G" default="d" />
    <userTask id="a" /><userTask id="b" /><userTask id="c" /><userTask id="e" /><userTask id="z" />
    <userTask id="poll" name="Poll">
      <standardLoopCharacteristics><loopCondition xsi:type="tFormalExpression" language="groovy">tries &lt; 3</loopCondition></standardLoopCharacteristics>
    </userTask>
    <sequenceFlow id="plain" name="a" sourceRef="g" targetRef="a"><conditionExpression xsi:type="tFormalExpression">x &gt; 1</conditionExpression></sequenceFlow>
    <sequenceFlow id="named" name="b" sourceRef="g" targetRef="b"><conditionExpression xsi:type="tFormalExpression" language="https://www.omg.org/spec/DMN/20191111/FEEL/">x &gt; 2</conditionExpression></sequenceFlow>
    <sequenceFlow id="juel" name="c" sourceRef="g" targetRef="c"><conditionExpression xsi:type="tFormalExpression">${{x gt 3}}</conditionExpression></sequenceFlow>
    <sequenceFlow id="py" name="e" sourceRef="g" targetRef="e"><conditionExpression xsi:type="tFormalExpression" language="text/x-python">x &gt; 4 and y is None</conditionExpression></sequenceFlow>
    <sequenceFlow id="d" name="z" sourceRef="g" targetRef="z" />
  </process>
</definitions>"#,
        HEAD.replace(
            "id=\"Definitions_1\"",
            "id=\"Definitions_1\" expressionLanguage=\"http://www.omg.org/spec/DMN/20180521/FEEL/\""
        )
    );
    let (source, remarks) = tracegate::bpmn::import(&xml).unwrap();
    let flow = |id: &str| source.edges.iter().find(|e| e.id == id).unwrap();
    assert_eq!(flow("plain").condition, "=x > 1", "the file's own language is FEEL");
    assert_eq!(flow("named").condition, "=x > 2");
    assert_eq!(flow("juel").condition, "x gt 3", "JUEL says what it is by its braces");
    assert_eq!((flow("py").condition.as_str(), flow("py").language().as_str()), ("x > 4 and y is None", "python"));
    assert!(flow("py").scripted() && !flow("named").scripted());
    // The condition of a loop keeps its language too: a worker evaluates it, as for a flow.
    assert!(remarks.is_empty(), "{remarks:?}");
    let poll = source.nodes.iter().find(|n| n.id == "poll").unwrap();
    assert_eq!(poll.data["loop"], json!({ "condition": "tries < 3", "language": "groovy" }));
    let app = App::temporary().unwrap();
    let stored = run(&app, "process_create", json!({ "source": xml }));
    let xml_again = run(&app, "process_export", json!({ "process_id": stored["id"], "format": "bpmn" }))["source"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        xml_again.contains(
            r#"<bpmn:loopCondition xsi:type="bpmn:tFormalExpression" language="groovy">tries &lt; 3</bpmn:loopCondition>"#
        ),
        "{xml_again}"
    );

    // Choreographies and conversations say how participants talk to each other: nothing to execute.
    let talk = format!(
        r#"{HEAD}
  <collaboration id="c"><participant id="pa" processRef="p" /><conversation id="conv" name="Ordering" /></collaboration>
  <choreography id="ch"><startEvent id="cs" /></choreography>
  <process id="p" name="Talk"><userTask id="t" name="T" /></process>
</definitions>"#
    );
    let (source, remarks) = tracegate::bpmn::import(&talk).unwrap();
    assert_eq!(source.nodes.len(), 1);
    assert_eq!(remarks.len(), 2, "{remarks:?}");
    assert!(remarks[0].contains("The file contains a choreography") && remarks[1].contains("The file contains a conversation"));

    // A file of Tracegate's own from before languages were named: '=' and no language is its own language.
    let own = r#"<?xml version="1.0" encoding="UTF-8"?>
<bpmn:definitions xmlns:bpmn="http://www.omg.org/spec/BPMN/20100524/MODEL" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:tracegate="urn:tracegate:bpmn-extension:1.0" id="D" exporter="Tracegate">
  <bpmn:process id="p" name="Own">
    <bpmn:exclusiveGateway id="g" name="G" default="d" />
    <bpmn:task id="a" /><bpmn:task id="b" /><bpmn:task id="z" />
    <bpmn:intermediateCatchEvent id="until"><bpmn:conditionalEventDefinition><bpmn:condition xsi:type="bpmn:tFormalExpression">=stock &gt; 0</bpmn:condition></bpmn:conditionalEventDefinition></bpmn:intermediateCatchEvent>
    <bpmn:sequenceFlow id="native" name="a" sourceRef="g" targetRef="a"><bpmn:conditionExpression xsi:type="bpmn:tFormalExpression">=checks.ok</bpmn:conditionExpression></bpmn:sequenceFlow>
    <bpmn:sequenceFlow id="feel" name="b" sourceRef="g" targetRef="b"><bpmn:conditionExpression xsi:type="bpmn:tFormalExpression" language="feel">=count(list) &gt; 2</bpmn:conditionExpression></bpmn:sequenceFlow>
    <bpmn:sequenceFlow id="d" name="z" sourceRef="g" targetRef="z" />
  </bpmn:process>
</bpmn:definitions>"#;
    let (source, remarks) = tracegate::bpmn::import(own).unwrap();
    assert!(remarks.is_empty(), "{remarks:?}");
    let flow = |id: &str| source.edges.iter().find(|e| e.id == id).unwrap();
    assert_eq!(flow("native").condition, "checks.ok");
    assert_eq!(flow("feel").condition, "=count(list) > 2");
    assert_eq!(source.nodes.iter().find(|n| n.id == "until").unwrap().data["condition"], "stock > 0");
}

/// Event definitions written once at the top of the file and referred to by their id.
const REFERRED: &str = r##"
  <message id="m_order" name="order" />
  <signal id="sig_stop" name="stop" />
  <messageEventDefinition id="def_order" messageRef="m_order" />
  <timerEventDefinition id="def_wait"><timeDuration>PT10M</timeDuration></timerEventDefinition>
  <signalEventDefinition id="def_stop" signalRef="sig_stop" />
  <process id="refs" name="Referred" isExecutable="true">
    <startEvent id="placed" name="Placed"><eventDefinitionRef>def_order</eventDefinitionRef></startEvent>
    <userTask id="work" name="Work" />
    <boundaryEvent id="late" name="Late" attachedToRef="work"><eventDefinitionRef>tns:def_wait</eventDefinitionRef></boundaryEvent>
    <userTask id="chase" name="Chase" />
    <intermediateCatchEvent id="either" name="Either">
      <eventDefinitionRef>def_stop</eventDefinitionRef>
      <timerEventDefinition><timeDuration>PT1H</timeDuration></timerEventDefinition>
    </intermediateCatchEvent>
    <userTask id="after" name="After" />
    <endEvent id="done" name="Done"><eventDefinitionRef>nowhere</eventDefinitionRef></endEvent>
    <sequenceFlow id="f1" sourceRef="placed" targetRef="work" />
    <sequenceFlow id="f2" sourceRef="work" targetRef="either" />
    <sequenceFlow id="f3" sourceRef="either" targetRef="after" />
    <sequenceFlow id="f4" sourceRef="after" targetRef="done" />
    <sequenceFlow id="f5" sourceRef="late" targetRef="chase" />
  </process>
</definitions>"##;

#[test]
fn an_event_definition_referred_to_counts_as_one_written_in_the_event() {
    let app = App::temporary().unwrap();
    let p = run(&app, "process_create", json!({ "source": format!("{HEAD}{REFERRED}") }));
    assert_eq!(node(&p, "placed")["data"], json!({ "event_type": "message", "message": "order" }));
    assert_eq!(node(&p, "late")["data"], json!({ "event_type": "timer", "duration": "PT10M" }));
    // One referred to and one written in the event: an event with several definitions.
    assert_eq!(
        node(&p, "either")["data"],
        json!({ "events": [{ "event_type": "signal", "signal": "stop" }, { "event_type": "timer", "duration": "PT1H" }] })
    );
    let said = remarks(&p);
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("'Done' refers to the event definition 'nowhere', which the file does not hold"), "{said:?}");
    assert!(node(&p, "done").get("data").is_none(), "{}", node(&p, "done"));

    // They execute: the message creates the item, the signal lets the event with two definitions pass.
    let started = run(&app, "message_publish", json!({ "name": "order", "item_name": "o-1" }));
    let id = started["started"][0]["item_id"].as_str().unwrap().to_string();
    assert_eq!(current(&app, &id), ["Work"]);
    close(&app, &id, "work");
    assert_eq!(current(&app, &id), ["Either"]);
    run(&app, "signal_publish", json!({ "name": "stop" }));
    assert_eq!(current(&app, &id), ["After"]);
    // And the timer on the boundary fires.
    let second = register(&app, &p, "o-2", json!({}));
    assert_eq!(ring(&app, &second, "late"), 1);
    assert_eq!(current(&app, &second), ["Chase"]);

    // Out again the definitions are written inside their events, and come back the same.
    let out =
        run(&app, "process_export", json!({ "process_id": p["id"], "format": "bpmn" }))["source"].as_str().unwrap().to_string();
    assert!(!out.contains("eventDefinitionRef"), "{out}");
    let again = run(&app, "process_create", json!({ "name": "again", "source": out }));
    assert_eq!(shape(&again["graph"]), shape(&p["graph"]));
    assert!(remarks(&again).is_empty(), "{:?}", remarks(&again));
}

/// What Camunda 7 hands a called process and takes back from it: `camunda:in` and `camunda:out`.
const CALLS: &str = r##"
  <signal id="sig" name="told" />
  <process id="caller" name="Caller" isExecutable="true">
    <startEvent id="start" />
    <callActivity id="ask" name="Ask" calledElement="Child">
      <extensionElements>
        <camunda:in source="x" target="question" />
        <camunda:in sourceExpression="${x * 2}" target="twice" />
        <camunda:in businessKey="#{execution.processBusinessKey}" />
        <camunda:out source="answer" target="y" />
        <camunda:out sourceExpression="${answer + extra}" target="sum" />
      </extensionElements>
    </callActivity>
    <callActivity id="all" name="All" calledElement="Child">
      <extensionElements><camunda:in variables="all" /><camunda:out variables="all" /></extensionElements>
    </callActivity>
    <callActivity id="own" name="Own" calledElement="Child">
      <extensionElements>
        <camunda:inputOutput>
          <camunda:inputParameter name="question">${x + 100}</camunda:inputParameter>
          <camunda:outputParameter name="result">${got}</camunda:outputParameter>
        </camunda:inputOutput>
        <camunda:in variables="all" local="true" />
        <camunda:out source="answer" target="got" local="true" />
      </extensionElements>
    </callActivity>
    <callActivity id="odd" name="Odd" calledElement="Child">
      <extensionElements>
        <camunda:in variables="all" />
        <camunda:in source="x" target="question" />
        <camunda:in businessKey="${orderNo}" />
        <camunda:in source="x" target="not a name" />
        <camunda:in source="x" target="mine" local="true" />
      </extensionElements>
    </callActivity>
    <callActivity id="one_way" name="One way" calledElement="Child">
      <extensionElements><camunda:out source="answer" target="z" /></extensionElements>
    </callActivity>
    <intermediateThrowEvent id="tell" name="Tell">
      <signalEventDefinition signalRef="sig"><extensionElements><camunda:in variables="all" /></extensionElements></signalEventDefinition>
    </intermediateThrowEvent>
    <userTask id="rest" name="Rest" />
    <sequenceFlow id="f1" sourceRef="start" targetRef="ask" />
    <sequenceFlow id="f2" sourceRef="ask" targetRef="all" />
    <sequenceFlow id="f3" sourceRef="all" targetRef="own" />
    <sequenceFlow id="f4" sourceRef="own" targetRef="odd" />
    <sequenceFlow id="f5" sourceRef="odd" targetRef="one_way" />
    <sequenceFlow id="f6" sourceRef="one_way" targetRef="tell" />
    <sequenceFlow id="f7" sourceRef="tell" targetRef="rest" />
  </process>
</definitions>"##;

#[test]
fn what_camunda_7_hands_a_called_process_and_takes_back_is_carried_out() {
    let app = App::temporary().unwrap();
    run(
        &app,
        "process_create",
        json!({ "source": "name: Child\nnodes:\n  - { id: c, kind: \"bpmn:task\", name: C, data: { set: { answer: \"question + 1\", extra: \"1\" } } }\n  - { id: hold, kind: \"bpmn:task\", name: Hold }\nedges:\n  - { from: c, to: hold }\n" }),
    );
    let p = run(&app, "process_create", json!({ "source": format!("{HEAD}{CALLS}") }));
    // Named variables and expressions: the inputs and outputs of the call.
    assert_eq!(
        node(&p, "ask")["data"],
        json!({
            "called_process": "Child",
            "input": { "question": "x", "twice": "x * 2" },
            "output": { "y": "answer", "sum": "answer + extra" },
        })
    );
    // All in is what a call activity without inputs does here; all out is said outright.
    assert_eq!(node(&p, "all")["data"], json!({ "called_process": "Child", "output_all": true }));
    // Its own variables only (`local`), and an output parameter that passes on what came out.
    assert_eq!(
        node(&p, "own")["data"],
        json!({ "called_process": "Child", "input": { "question": "x + 100" }, "output": { "result": "answer" } })
    );
    // Everything and one more in addition; and nothing at all, where the file has outs but no ins.
    assert_eq!(node(&p, "odd")["data"], json!({ "called_process": "Child", "input": { "question": "x" }, "input_all": true }));
    assert_eq!(
        node(&p, "one_way")["data"],
        json!({ "called_process": "Child", "input_all": false, "output": { "z": "answer" } })
    );
    // The thrown signal carries everything, as in the file.
    assert_eq!(node(&p, "tell")["data"]["payload"], "all");
    let said = remarks(&p);
    for expected in [
        "The business key 'orderNo' that call activity 'Odd' gives the called process was not taken over",
        "Of the input and output mappings of 'Odd', 'not a name' could not be taken over",
        "Call activity 'Odd' hands over 'x' as one of its own variables (local), but it has no input parameter of that name; 'mine' was left out",
    ] {
        assert!(said.iter().any(|r| r.contains(expected)), "no remark '{expected}' in {said:?}");
    }
    assert_eq!(said.len(), 3, "{said:?}");

    // It runs. Ask: the child gets what the mappings name, and the outputs come back.
    let id = register(&app, &p, "p", json!({ "x": 41, "question": 1 }));
    let child = |n: usize| item(&app, &id)["tracking"]["children"][n]["item_id"].as_str().unwrap().to_string();
    let sent = child(0);
    assert_eq!(item(&app, &sent)["variables"], json!({ "question": 41, "twice": 82.0, "answer": 42.0, "extra": 1.0 }));
    close(&app, &sent, "hold");
    let now = item(&app, &id);
    assert_eq!((&now["variables"]["y"], &now["variables"]["sum"]), (&json!(42.0), &json!(43.0)));
    assert!(now["variables"].get("answer").is_none() && now["variables"].get("twice").is_none(), "{}", now["variables"]);
    // All: everything goes in, and what the child changed comes back under its own names.
    assert_eq!(names(&now["tracking"]["current"]), ["All"]);
    let sent = child(1);
    assert_eq!(item(&app, &sent)["variables"]["x"], 41);
    close(&app, &sent, "hold");
    let now = item(&app, &id);
    assert_eq!(now["variables"]["all"]["variables"], json!({ "answer": 2.0, "extra": 1.0 }));
    assert_eq!((&now["variables"]["answer"], &now["variables"]["extra"]), (&json!(2.0), &json!(1.0)));
    // Own: only the call activity's own variable goes in, and the output parameter takes the answer.
    assert_eq!(names(&now["tracking"]["current"]), ["Own"]);
    let sent = child(2);
    assert_eq!(item(&app, &sent)["variables"], json!({ "question": 141.0, "answer": 142.0, "extra": 1.0 }));
    close(&app, &sent, "hold");
    let now = item(&app, &id);
    assert_eq!(now["variables"]["result"], 142.0);
    assert!(now["variables"].get("got").is_none(), "{}", now["variables"]);
    assert_eq!(now["variables"]["answer"], 2.0, "nothing but the output came back: the answer is still the earlier one");
    // Odd: everything, and the question in addition (it takes the place of the item's own).
    let sent = child(3);
    assert_eq!((&item(&app, &sent)["variables"]["x"], &item(&app, &sent)["variables"]["question"]), (&json!(41), &json!(41)));
    close(&app, &sent, "hold");
    // One way: the child is handed nothing, so its first step has no question to work with.
    let sent = child(4);
    let stuck = item(&app, &sent);
    assert_eq!(stuck["variables"], json!({}));
    assert_eq!(names(&stuck["tracking"]["current"]), ["C"]);
    run(&app, "item_update", json!({ "item_id": sent, "variables": { "question": 1 } }));
    run(&app, "item_advance", json!({ "item_id": sent }));
    close(&app, &sent, "hold");
    let now = item(&app, &id);
    assert_eq!(now["variables"]["z"], 2.0);
    assert_eq!(names(&now["tracking"]["current"]), ["Rest"]);

    // Out again and back unchanged, without remarks: the file is Tracegate's own then.
    let out =
        run(&app, "process_export", json!({ "process_id": p["id"], "format": "bpmn" }))["source"].as_str().unwrap().to_string();
    let again = run(&app, "process_create", json!({ "name": "again", "source": out }));
    assert_eq!(shape(&again["graph"]), shape(&p["graph"]));
    assert!(remarks(&again).is_empty(), "{:?}", remarks(&again));
}

/// Scripts and a condition kept in files of their own, as Camunda 7 refers to them.
const OUTSIDE: &str = r##"
  <process id="outside" name="Outside" isExecutable="true">
    <startEvent id="start" />
    <scriptTask id="check" name="Check" scriptFormat="groovy" camunda:resource="classpath://org/acme/check.groovy" />
    <scriptTask id="tidy" name="Tidy" camunda:resource="deployment://tidy.js" />
    <scriptTask id="lost" name="Lost" scriptFormat="python" camunda:resource="classpath://scripts/lost.py" />
    <exclusiveGateway id="size" name="Size?" default="f_small" />
    <userTask id="big" name="Big" />
    <userTask id="huge" name="Huge" />
    <userTask id="small" name="Small" />
    <sequenceFlow id="f1" sourceRef="start" targetRef="check" />
    <sequenceFlow id="f2" sourceRef="check" targetRef="tidy" />
    <sequenceFlow id="f3" sourceRef="tidy" targetRef="lost" />
    <sequenceFlow id="f4" sourceRef="lost" targetRef="size" />
    <sequenceFlow id="f_big" name="big" sourceRef="size" targetRef="big"><conditionExpression xsi:type="tFormalExpression" language="javascript" camunda:resource="classpath://conditions/big.js" /></sequenceFlow>
    <sequenceFlow id="f_huge" name="huge" sourceRef="size" targetRef="huge"><conditionExpression xsi:type="tFormalExpression" camunda:resource="deployment://huge.js" /></sequenceFlow>
    <sequenceFlow id="f_small" name="small" sourceRef="size" targetRef="small" />
  </process>
</definitions>"##;

#[test]
fn scripts_kept_outside_the_file_are_taken_in_when_given_with_the_import() {
    let app = App::temporary().unwrap();
    // Without the files: each is named, with how to give it.
    let bare = run(&app, "process_create", json!({ "source": format!("{HEAD}{OUTSIDE}") }));
    let said = remarks(&bare);
    assert_eq!(said.len(), 5, "{said:?}");
    assert!(
        said.iter().any(|r| r.contains(
            "The script of 'Check' is in the file 'classpath://org/acme/check.groovy', which was not given: the task has no script and waits for a person. To have it run, give its text with the import, as resources: {\"check.groovy\": \"...\"}."
        )),
        "{said:?}"
    );
    assert!(
        said.iter()
            .any(|r| r
                .contains("The condition of flow 'f_big' is in the file 'classpath://conditions/big.js', which was not given")),
        "{said:?}"
    );
    assert_eq!(node(&bare, "check")["data"], json!({ "task_type": "script", "script_format": "groovy" }));
    assert_eq!(node(&bare, "tidy")["data"], json!({ "task_type": "script", "script_format": "javascript" }));
    assert_eq!(bare["resolved"]["check"]["performer"], "person");

    // With them: found by the reference as written, by its path, or by the file name alone.
    let given = json!({
        "classpath://org/acme/check.groovy": "println 'checked'\n",
        "tidy.js": "console.log('tidy')",
        "conditions/big.js": "amount > 100\n",
        "/huge.js": "amount > 1000",
        "notes.txt": "never mentioned",
    });
    let p =
        run(&app, "process_create", json!({ "name": "With files", "source": format!("{HEAD}{OUTSIDE}"), "resources": given }));
    assert_eq!(
        node(&p, "check")["data"],
        json!({ "task_type": "script", "script": "println 'checked'\n", "script_format": "groovy" })
    );
    // The language comes from the ending of the file where the task does not name one.
    assert_eq!(
        node(&p, "tidy")["data"],
        json!({ "task_type": "script", "script": "console.log('tidy')", "script_format": "javascript" })
    );
    assert_eq!(node(&p, "lost")["data"], json!({ "task_type": "script", "script_format": "python" }));
    assert_eq!(edge(&p, "f_big")["condition"], "amount > 100");
    assert_eq!(edge(&p, "f_big")["data"], json!({ "language": "javascript" }));
    assert_eq!(edge(&p, "f_huge")["condition"], "amount > 1000");
    assert_eq!(edge(&p, "f_huge")["data"], json!({ "language": "javascript" }), "the language comes from the ending of the file");
    let said = remarks(&p);
    assert_eq!(said.len(), 2, "{said:?}");
    assert!(
        said.iter().any(|r| r.contains("The script of 'Lost' is in the file 'classpath://scripts/lost.py', which was not given"))
    );
    assert!(said.iter().any(|r| r == "The resource 'notes.txt' was given, but nothing in the file refers to it."), "{said:?}");
    assert_eq!(p["resolved"]["check"]["performer"], "worker");

    // They run: each script as a job of its interpreter, and the conditions on a worker.
    let id = register(&app, &p, "x", json!({ "amount": 250 }));
    let job = run(&app, "job_claim", json!({ "worker": "w" }))["job"].clone();
    assert_eq!(job["spec"]["command"], "groovy \"$TG_SCRIPT\"");
    assert_eq!(job["spec"]["script"], "println 'checked'\n");
    run(&app, "job_complete", json!({ "job_id": job["id"], "token": job["token"], "exit_code": 0 }));
    let job = run(&app, "job_claim", json!({ "worker": "w" }))["job"].clone();
    assert_eq!((&job["spec"]["command"], &job["spec"]["script"]), (&json!("node \"$TG_SCRIPT\""), &json!("console.log('tidy')")));
    run(&app, "job_complete", json!({ "job_id": job["id"], "token": job["token"], "exit_code": 0 }));
    assert_eq!(current(&app, &id), ["Lost"]);
    close(&app, &id, "lost");
    // A worker is asked for both conditions; its answers pick the way.
    let job = run(&app, "job_claim", json!({ "worker": "w" }))["job"].clone();
    assert_eq!(job["spec"]["script_file"], "conditions.js");
    assert_eq!(job["spec"]["env"]["TG_CONDITIONS"], json!(r#"{"f_big":"amount > 100","f_huge":"amount > 1000"}"#));
    run(
        &app,
        "job_complete",
        json!({ "job_id": job["id"], "token": job["token"], "exit_code": 0, "output": { "f_big": false, "f_huge": true } }),
    );
    assert_eq!(current(&app, &id), ["Huge"]);

    // Replacing the diagram of a process takes the files the same way.
    let replaced = run(
        &app,
        "process_import",
        json!({ "process_id": bare["id"], "source": format!("{HEAD}{OUTSIDE}"), "resources": { "scripts/lost.py": "print('found')" } }),
    );
    assert_eq!(node(&replaced, "lost")["data"]["script"], "print('found')");
    assert_eq!(remarks(&replaced).len(), 4, "{:?}", remarks(&replaced));

    // Out again the scripts are written in the file, and come back the same.
    let out =
        run(&app, "process_export", json!({ "process_id": p["id"], "format": "bpmn" }))["source"].as_str().unwrap().to_string();
    assert!(out.contains("println 'checked'") && !out.contains("classpath:"), "{out}");
    let again = run(&app, "process_create", json!({ "name": "again", "source": out }));
    assert_eq!(shape(&again["graph"]), shape(&p["graph"]));
    assert!(remarks(&again).is_empty(), "{:?}", remarks(&again));
}

#[test]
fn names_of_events_gates_and_flows_are_written_where_the_diagram_writes_them() {
    let app = App::temporary().unwrap();
    let p = run(
        &app,
        "process_create",
        json!({ "source": r#"
name: Named
nodes:
  - { id: start, kind: "bpmn:startEvent", name: Asked }
  - { id: fine, kind: "bpmn:exclusiveGateway", name: "All fine?" }
  - { id: work, kind: "bpmn:task", name: Work }
  - { id: end, kind: "bpmn:endEvent", name: Finished }
edges:
  - { from: start, to: fine }
  - { id: yes, from: fine, to: end, name: "yes" }
  - { id: no, from: fine, to: work, name: "no" }
  - { from: work, to: end }
"# }),
    );
    let graph: tracegate::model::Graph = serde_json::from_value(p["graph"].clone()).unwrap();
    let drawing = tracegate::layout::drawing(&graph);
    let out =
        run(&app, "process_export", json!({ "process_id": p["id"], "format": "bpmn" }))["source"].as_str().unwrap().to_string();
    let bounds = |r: &tracegate::layout::Rect| {
        format!(
            "<bpmndi:BPMNLabel>\n          <dc:Bounds x=\"{:.0}\" y=\"{:.0}\" width=\"{:.0}\" height=\"{:.0}\" />",
            r.0,
            r.1,
            r.2 - r.0,
            r.3 - r.1
        )
    };
    for id in ["start", "fine", "end"] {
        let shape =
            out.split(&format!("<bpmndi:BPMNShape id=\"{id}_di\"")).nth(1).unwrap().split("</bpmndi:BPMNShape>").next().unwrap();
        assert!(shape.contains(&bounds(&drawing.name_boxes[id])), "{id}: {shape}");
    }
    for id in ["yes", "no"] {
        let edge =
            out.split(&format!("<bpmndi:BPMNEdge id=\"{id}_di\"")).nth(1).unwrap().split("</bpmndi:BPMNEdge>").next().unwrap();
        assert!(edge.contains(&bounds(&drawing.label_boxes[id])), "{id}: {edge}");
    }
    // An action writes its name inside its shape, a flow without a name has none: no label for them.
    assert_eq!(out.matches("<bpmndi:BPMNLabel>").count(), 5);
    // Reading the file again gives the same diagram: the places of names are worked out, not stored.
    let again = run(&app, "process_create", json!({ "name": "again", "source": out }));
    assert_eq!(shape(&again["graph"]), shape(&p["graph"]));
    assert!(remarks(&again).is_empty(), "{:?}", remarks(&again));
}

#[test]
fn conditions_of_elements_keep_their_scripting_language_both_ways() {
    let xml = format!(
        r#"{HEAD}
  <process id="p" name="Scripted own conditions">
    <userTask id="each" name="Each">
      <multiInstanceLoopCharacteristics camunda:collection="rows" camunda:elementVariable="row" xmlns:camunda="http://camunda.org/schema/1.0/bpmn">
        <completionCondition xsi:type="tFormalExpression" language="javascript">instances.completed &gt;= 2</completionCondition>
      </multiInstanceLoopCharacteristics>
    </userTask>
    <adHocSubProcess id="any" name="Any">
      <userTask id="step" name="Step" />
      <completionCondition xsi:type="tFormalExpression" language="text/x-python">len(loose) == 0</completionCondition>
    </adHocSubProcess>
    <intermediateCatchEvent id="enough" name="Enough">
      <conditionalEventDefinition><condition xsi:type="tFormalExpression" language="groovy">stock &gt;= 10</condition></conditionalEventDefinition>
    </intermediateCatchEvent>
    <complexGateway id="join" name="Join">
      <activationCondition xsi:type="tFormalExpression" language="javascript">arrived &gt;= 2</activationCondition>
    </complexGateway>
  </process>
</definitions>"#
    );
    let (source, remarks) = tracegate::bpmn::import(&xml).unwrap();
    let data = |id: &str| source.nodes.iter().find(|n| n.id == id).unwrap().data.clone();
    assert_eq!(data("each")["multi_instance"]["completion_condition"], "instances.completed >= 2");
    assert_eq!(data("each")["multi_instance"]["completion_language"], "javascript");
    assert_eq!(
        (&data("any")["completion_condition"], &data("any")["completion_language"]),
        (&json!("len(loose) == 0"), &json!("python"))
    );
    assert_eq!((&data("enough")["condition"], &data("enough")["language"]), (&json!("stock >= 10"), &json!("groovy")));
    // The one condition the engine works out itself while paths arrive: no worker is asked for it.
    assert_eq!(data("join").get("language"), None);
    assert_eq!(remarks.len(), 1, "{remarks:?}");
    assert!(
        remarks[0]
            .contains("The activation condition of 'Join' is written in 'javascript'. It is worked out by the engine itself")
    );

    let app = App::temporary().unwrap();
    let stored = run(&app, "process_create", json!({ "source": xml }));
    let out = run(&app, "process_export", json!({ "process_id": stored["id"], "format": "bpmn" }))["source"]
        .as_str()
        .unwrap()
        .to_string();
    for expected in [
        r#"<bpmn:completionCondition xsi:type="bpmn:tFormalExpression" language="javascript">instances.completed &gt;= 2</bpmn:completionCondition>"#,
        r#"<bpmn:completionCondition xsi:type="bpmn:tFormalExpression" language="python">len(loose) == 0</bpmn:completionCondition>"#,
        r#"<bpmn:condition xsi:type="bpmn:tFormalExpression" language="groovy">stock &gt;= 10</bpmn:condition>"#,
    ] {
        assert!(out.contains(expected), "missing {expected} in\n{out}");
    }
    let again = run(&app, "process_create", json!({ "name": "again", "source": out }));
    assert_eq!(shape(&again["graph"]), shape(&stored["graph"]));
}

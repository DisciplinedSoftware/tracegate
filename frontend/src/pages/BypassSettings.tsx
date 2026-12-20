import { useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { api, type BypassSettings as Settings, type Person } from "../api";
import { useProject } from "../project";
import { ErrorBox, useActor } from "../util";
import { PersonKeys } from "../components/PersonKeys";

const PROJECT: [string, string][] = [
  ["unset", "Not set: not allowed unless a process or step allows it"],
  ["allowed", "Allowed, unless a process or step says otherwise"],
  ["not_allowed", "Not allowed, unless a process or step allows it"],
  ["forbidden", "Forbidden, whatever a process or step says"],
];

/** Who may let a run past a mandatory step, and who approves: set by a person, never by an agent. */
export function BypassSettings() {
  const { projectId, project } = useProject();
  const [actor] = useActor();
  const client = useQueryClient();
  const settings = useQuery({ queryKey: ["bypass-settings", projectId], queryFn: () => api.bypassSettings(projectId!), enabled: !!projectId });
  const processes = useQuery({ queryKey: ["processes", "process", projectId], queryFn: () => api.processes("process", projectId), enabled: !!projectId });
  const saved = (s: Settings) => client.setQueryData(["bypass-settings", projectId], s);
  const configure = useMutation({
    mutationFn: (change: { bypass?: string; approval?: string }) => api.bypassConfigure(projectId!, change, actor),
    onSuccess: saved,
  });
  const rule = useMutation({
    mutationFn: (r: { processId: string; nodeId: string | null; allowed: boolean | null }) => api.bypassRule(r.processId, r.nodeId, r.allowed, actor),
    onSuccess: saved,
  });
  if (!projectId || !settings.data) return <ErrorBox error={settings.error} />;
  const s = settings.data;
  const noName = !actor.trim();
  const ruleOf = (processId: string, nodeId: string | null) => s.rules.find((r) => r.process_id === processId && r.node_id === nodeId);
  const value = (r?: { allowed: boolean }) => (r ? (r.allowed ? "allowed" : "not_allowed") : "inherit");
  const set = (processId: string, nodeId: string | null, v: string) =>
    rule.mutate({ processId, nodeId, allowed: v === "inherit" ? null : v === "allowed" });
  return (
    <section className="page bypass-settings" aria-label="Bypass settings">
      <header className="page-head">
        <h1>Bypass: {project?.name}</h1>
      </header>
      <p className="muted">
        A bypass lets a run past a mandatory step that holds it back: asked for with a reason, confirmed by typing the step's name, then approved. The step is
        shown and counted as bypassed, never as accepted. The nearest setting wins: the step's, then its process's, then the project's; a project that forbids it
        forbids it everywhere.
      </p>
      {noName && <p className="held">Give your name (at the top) to change these settings.</p>}
      <h2>Project</h2>
      <label>
        Bypass{" "}
        <select
          aria-label="Project bypass"
          value={s.bypass ?? "unset"}
          disabled={noName || configure.isPending}
          onChange={(e) => configure.mutate({ bypass: e.target.value })}
        >
          {PROJECT.map(([k, label]) => (
            <option key={k} value={k}>
              {label}
            </option>
          ))}
        </select>
      </label>{" "}
      <label>
        Approved by{" "}
        <select
          aria-label="Bypass approval"
          value={s.approval}
          disabled={noName || configure.isPending}
          onChange={(e) => configure.mutate({ approval: e.target.value })}
        >
          <option value="same_person">the same person, in a separate step</option>
          <option value="another_person">another person, with the owner or approver role</option>
        </select>
      </label>
      <ErrorBox error={configure.error} />

      <h2>Processes and steps</h2>
      <table>
        <tbody>
          {(processes.data ?? []).map((p) => (
            <ProcessRules key={p.id} processId={p.id} name={p.name} settings={s} disabled={noName || rule.isPending} value={value} ruleOf={ruleOf} set={set} />
          ))}
        </tbody>
      </table>
      <ErrorBox error={rule.error} />

      <People people={s.people} actor={actor} approval={s.approval} onDone={() => void client.invalidateQueries({ queryKey: ["bypass-settings", projectId] })} />
      <PersonKeys people={s.people} actor={actor} />
    </section>
  );
}

function ProcessRules(props: {
  processId: string;
  name: string;
  settings: Settings;
  disabled: boolean;
  value: (r?: { allowed: boolean }) => string;
  ruleOf: (p: string, n: string | null) => Settings["rules"][number] | undefined;
  set: (p: string, n: string | null, v: string) => void;
}) {
  const { processId, disabled, value, ruleOf, set } = props;
  const process = useQuery({ queryKey: ["process", processId], queryFn: () => api.process(processId) });
  const [adding, setAdding] = useState("");
  const steps = (process.data?.graph.nodes ?? []).filter((n) => n.data?.mandatory || n.data?.progress || n.data?.called_process);
  const ruled = props.settings.rules.filter((r) => r.process_id === processId && r.node_id);
  const choice = (nodeId: string | null, label: string) => (
    <select aria-label={label} value={value(ruleOf(processId, nodeId))} disabled={disabled} onChange={(e) => set(processId, nodeId, e.target.value)}>
      <option value="inherit">{nodeId ? "as its process says" : "as the project says"}</option>
      <option value="allowed">allowed</option>
      <option value="not_allowed">not allowed</option>
    </select>
  );
  return (
    <>
      <tr>
        <th>{props.name}</th>
        <td>{choice(null, `Bypass of ${props.name}`)}</td>
      </tr>
      {ruled.map((r) => {
        const node = steps.find((n) => n.id === r.node_id);
        return (
          <tr key={r.node_id}>
            <td className="muted">· {node?.name || r.node_id}</td>
            <td>{choice(r.node_id, `Bypass of ${node?.name || r.node_id}`)}</td>
          </tr>
        );
      })}
      {steps.some((n) => !ruled.some((r) => r.node_id === n.id)) && (
        <tr>
          <td className="muted">
            <select aria-label={`Step of ${props.name}`} value={adding} onChange={(e) => setAdding(e.target.value)} disabled={disabled}>
              <option value="">A step of its own…</option>
              {steps
                .filter((n) => !ruled.some((r) => r.node_id === n.id))
                .map((n) => (
                  <option key={n.id} value={n.id}>
                    {n.name || n.id}
                  </option>
                ))}
            </select>
          </td>
          <td>
            {adding && (
              <>
                <button className="btn small" disabled={disabled} onClick={() => (set(processId, adding, "allowed"), setAdding(""))}>
                  Allow
                </button>{" "}
                <button className="btn small" disabled={disabled} onClick={() => (set(processId, adding, "not_allowed"), setAdding(""))}>
                  Do not allow
                </button>
              </>
            )}
          </td>
        </tr>
      )}
    </>
  );
}

function People(props: { people: Person[]; actor: string; approval: string; onDone: () => void }) {
  const [name, setName] = useState("");
  const [role, setRole] = useState<Person["role"]>("approver");
  const change = useMutation({
    mutationFn: (p: { name: string; role: Person["role"] | null }) => api.bypassPeople(p.name, p.role, props.actor),
    onSuccess: () => {
      setName("");
      props.onDone();
    },
  });
  const approvers = props.people.filter((p) => p.role !== "member").length;
  return (
    <>
      <h2>People</h2>
      <p className="muted small">
        The names people act under on this desktop, and who may approve another person's bypass. A name is what each says they are: roles say who approves,
        they do not sign anyone in. A key does (below): with touches asked for, who touched their key is who acts.
      </p>
      {props.approval === "another_person" && approvers < 2 && (
        <p className="held">
          Another person approves each bypass: with {approvers === 0 ? "no one" : "one person"} holding the owner or approver role, a bypass cannot be approved
          here{approvers === 1 ? " when that person asks for it" : ""}.
        </p>
      )}
      <table>
        <tbody>
          {props.people.map((p) => (
            <tr key={p.name}>
              <td>{p.name}</td>
              <td>{p.role}</td>
              <td>
                <button className="btn small" disabled={!props.actor.trim() || change.isPending} onClick={() => change.mutate({ name: p.name, role: null })}>
                  Remove
                </button>
              </td>
            </tr>
          ))}
        </tbody>
      </table>
      <form
        onSubmit={(e) => {
          e.preventDefault();
          change.mutate({ name: name.trim(), role });
        }}
      >
        <input value={name} onChange={(e) => setName(e.target.value)} placeholder="Name" aria-label="Person's name" />{" "}
        <select value={role} onChange={(e) => setRole(e.target.value as Person["role"])} aria-label="Role">
          <option value="owner">owner</option>
          <option value="approver">approver</option>
          <option value="member">member</option>
        </select>{" "}
        <button className="btn small" disabled={!name.trim() || !props.actor.trim() || change.isPending}>
          Name them
        </button>
      </form>
      <ErrorBox error={change.error} />
    </>
  );
}

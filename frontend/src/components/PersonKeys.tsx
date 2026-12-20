import { useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { api, type KeyPolicy, type Person, type PersonKey } from "../api";
import { ErrorBox } from "../util";

const POLICIES: [KeyPolicy, string][] = [
  ["off", "Not asked for (only adding and removing keys asks for one)"],
  ["bypass", "For bypass, its settings and the people who approve"],
  ["all", "For every change only a person may make (bypass and sharing)"],
];

const when = (at: string | null) => (at ? new Date(at).toLocaleString() : "");

/** How a key came in: the workspace's first, let in by a touch, or with a recovery code. */
function origin(k: PersonKey): string {
  if (k.recovered_with) return "added with a recovery code";
  if (k.endorsed_by) return "added with a touch";
  return "added when no key was in use";
}

/**
 * The passkeys and security keys people touch to show it is them, and whether changes ask for a
 * touch. A touch is something an agent cannot do: with it asked for, a name typed above is not
 * enough to confirm, approve or change these settings.
 */
export function PersonKeys(props: { people: Person[]; actor: string }) {
  const client = useQueryClient();
  const keys = useQuery({ queryKey: ["person-keys"], queryFn: api.personKeys });
  const refresh = () => void client.invalidateQueries({ queryKey: ["person-keys"] });
  const [label, setLabel] = useState("");
  const [codes, setCodes] = useState<{ person: string; codes: string[] } | null>(null);
  const add = useMutation({ mutationFn: (person: string) => api.personKeyAdd(person, label.trim(), props.actor), onSuccess: () => (setLabel(""), refresh()) });
  const remove = useMutation({ mutationFn: (id: string) => api.personKeyRemove(id, props.actor), onSuccess: refresh });
  const policy = useMutation({ mutationFn: (p: KeyPolicy) => api.personKeysPolicy(p, props.actor), onSuccess: refresh });
  const makeCodes = useMutation({ mutationFn: (person: string) => api.personRecoveryCodes(person, props.actor), onSuccess: (c) => (setCodes(c), refresh()) });
  const [lost, setLost] = useState({ person: "", code: "" });
  const recover = useMutation({
    mutationFn: () => api.personRecover(lost.person.trim(), lost.code.trim(), "added after a lost key"),
    onSuccess: () => (setLost({ person: "", code: "" }), refresh()),
  });
  const data = keys.data;
  if (!data) return <ErrorBox error={keys.error} />;
  const inUse = data.keys.filter((k) => !k.removed_at);
  const me = props.people.find((p) => p.name.toLowerCase() === props.actor.trim().toLowerCase());
  const mine = inUse.filter((k) => me && k.person === me.name);
  const myCodes = data.recovery_codes.find((c) => me && c.person === me.name)?.left ?? 0;
  const busy = add.isPending || remove.isPending || policy.isPending || makeCodes.isPending;
  return (
    <section className="person-keys" aria-label="Keys of people">
      <h2>Keys</h2>
      <p className="muted small">
        A passkey or security key is something a person holds: a program on this machine cannot touch it. With touches asked for, who touched their key is who
        acts, whatever name is typed, and another person's approval is another key's. Only public keys are kept. Each touch is kept with the run it was about,
        and the run's proof carries it.
      </p>
      <label>
        Touches{" "}
        <select aria-label="Touches asked for" value={data.policy} disabled={busy} onChange={(e) => policy.mutate(e.target.value as KeyPolicy)}>
          {POLICIES.map(([k, text]) => (
            <option key={k} value={k}>
              {text}
            </option>
          ))}
        </select>
      </label>
      {data.policy === "off" && me && (mine.length < 2 || myCodes === 0) && (
        <p className="held small">
          Before asking for touches: {mine.length < 2 ? "add a second key, " : ""}
          {myCodes === 0 ? "make recovery codes, " : ""}so that a lost key does not lock you out. Only someone with the owner role and a key turns this on or
          off.
        </p>
      )}
      <ErrorBox error={policy.error} />
      <table className="keys">
        <tbody>
          {props.people.map((p) => {
            const theirs = data.keys.filter((k) => k.person === p.name);
            const left = data.recovery_codes.find((c) => c.person === p.name)?.left ?? 0;
            return (
              <tr key={p.name}>
                <th>{p.name}</th>
                <td>
                  {theirs.length === 0 && <span className="muted">no key</span>}
                  <ul className="plain">
                    {theirs.map((k) => (
                      <li key={k.id} className={k.removed_at ? "muted" : undefined}>
                        <span title={`fingerprint ${k.fingerprint}`}>
                          {k.label || "key"} · {k.fingerprint.slice(0, 8)}…
                        </span>{" "}
                        <span className="muted small">
                          {origin(k)}, {when(k.created_at)}
                          {k.last_used_at ? `; last touched ${when(k.last_used_at)}` : ""}
                          {k.removed_at ? `; removed ${when(k.removed_at)}${k.removed_by ? ` by ${k.removed_by}` : ""}` : ""}
                        </span>{" "}
                        {!k.removed_at && (
                          <button className="btn small" disabled={busy} onClick={() => remove.mutate(k.id)}>
                            Remove
                          </button>
                        )}
                      </li>
                    ))}
                  </ul>
                  <span className="muted small">{left > 0 ? `${left} recovery code${left === 1 ? "" : "s"} left` : "no recovery codes"}</span>
                </td>
                <td>
                  <button className="btn small" disabled={busy} onClick={() => add.mutate(p.name)}>
                    Add a key
                  </button>{" "}
                  {theirs.some((k) => !k.removed_at) && (
                    <button className="btn small" disabled={busy} onClick={() => makeCodes.mutate(p.name)}>
                      Make recovery codes
                    </button>
                  )}
                </td>
              </tr>
            );
          })}
        </tbody>
      </table>
      <label>
        Name of the next key{" "}
        <input value={label} onChange={(e) => setLabel(e.target.value)} placeholder="YubiKey, laptop…" aria-label="Key name" />
      </label>
      <ErrorBox error={add.error ?? remove.error ?? makeCodes.error} />
      {codes && (
        <div className="recovery-codes" role="dialog" aria-label="Recovery codes">
          <p>
            <b>Recovery codes of {codes.person}</b>, shown only now. Each works once, in place of a lost key. Keep them apart from the keys; earlier unused codes
            no longer work.
          </p>
          <pre>{codes.codes.join("\n")}</pre>
          <button className="btn small" onClick={() => setCodes(null)}>
            I kept them
          </button>
        </div>
      )}
      <details>
        <summary>Lost every key?</summary>
        <p className="muted small">
          One of the person's recovery codes removes their keys and adds a new one, made now. Without codes, an owner removes the lost key, then adds the new one with a touch of their own key. When no key is left
          at all: stop Tracegate and run <code>tracegate reset-keys</code>; the journal keeps that it was done.
        </p>
        <form
          onSubmit={(e) => {
            e.preventDefault();
            recover.mutate();
          }}
        >
          <input value={lost.person} onChange={(e) => setLost({ ...lost, person: e.target.value })} placeholder="Name" aria-label="Whose key was lost" />{" "}
          <input value={lost.code} onChange={(e) => setLost({ ...lost, code: e.target.value })} placeholder="Recovery code" aria-label="Recovery code" />{" "}
          <button className="btn small" disabled={!lost.person.trim() || !lost.code.trim() || recover.isPending}>
            Add a new key
          </button>
        </form>
        <ErrorBox error={recover.error} />
      </details>
    </section>
  );
}

// The moment a report is of: now, or an earlier date and time, kept in the page's address (`as_of`)
// so that a link to the report says when. An earlier moment is rebuilt from the journal.
import { useEffect, useState } from "react";
import { useSearchParams } from "react-router-dom";

/** The moment chosen on this page (RFC 3339), or undefined for now. */
export function useAsOf(): [string | undefined, (moment: string | undefined) => void] {
  const [params, setParams] = useSearchParams();
  const asOf = params.get("as_of") ?? undefined;
  const set = (moment: string | undefined) =>
    setParams(
      (p) => {
        const next = new URLSearchParams(p);
        if (moment) next.set("as_of", moment);
        else next.delete("as_of");
        return next;
      },
      { replace: true },
    );
  return [asOf, set];
}

/** A date and time in the reader's zone, as `datetime-local` takes it. */
function local(iso: string): string {
  const d = new Date(iso);
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}T${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`;
}

export function AsOfPicker({ asOf, onChange }: { asOf: string | undefined; onChange: (moment: string | undefined) => void }) {
  // Applied when left or on Enter, not at each part of the date typed: an earlier moment is rebuilt.
  const [draft, setDraft] = useState(asOf ? local(asOf) : "");
  useEffect(() => setDraft(asOf ? local(asOf) : ""), [asOf]);
  const apply = () => {
    const moment = draft ? new Date(draft).toISOString() : undefined;
    if (moment !== asOf && (moment === undefined || !Number.isNaN(Date.parse(moment)))) onChange(moment);
  };
  return (
    <span className="as-of" style={{ display: "inline-flex", gap: 6, alignItems: "baseline", flexWrap: "wrap" }}>
      <label>
        As of{" "}
        <input
          type="datetime-local"
          step={1}
          aria-label="As of"
          value={draft}
          onChange={(e) => setDraft(e.target.value)}
          onBlur={apply}
          onKeyDown={(e) => {
            if (e.key === "Enter") apply();
          }}
        />
      </label>
      {asOf ? (
        <button type="button" className="link" onClick={() => onChange(undefined)}>
          Now
        </button>
      ) : (
        <span className="muted small">now, kept current</span>
      )}
    </span>
  );
}

/** What a report as of a moment is, said under it. */
export function asOfNote(asOf: string | undefined, live: string): string {
  return asOf
    ? `As it stood at ${new Date(asOf).toLocaleString()}: the runs, definitions, results and waits of then, rebuilt from the journal.`
    : live;
}

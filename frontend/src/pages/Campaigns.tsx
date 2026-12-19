import { useQuery } from "@tanstack/react-query";
import { useState } from "react";
import { Link, useSearchParams } from "react-router-dom";
import { api } from "../api";
import { AsOfPicker, asOfNote, useAsOf } from "../execution/AsOf";
import { CampaignReport } from "../execution/CampaignReport";
import { useProject } from "../project";

/** Campaign reports of the current project (or of every project): live, or as they stood at an earlier moment. */
export function Campaigns() {
  const { projectId } = useProject();
  const [params, setParams] = useSearchParams();
  const campaign = params.get("campaign") ?? "";
  const campaigns = useQuery({
    queryKey: ["campaigns", projectId],
    queryFn: () => api.campaigns(projectId!),
    enabled: !!projectId,
  });
  const [asOf, setAsOf] = useAsOf();
  // Archived runs are counted unless the reader leaves them out (`archived=0` in the address).
  const [withArchived, setWithArchived] = useState(params.get("archived") !== "0");
  const report = useQuery({
    queryKey: ["report-campaign", projectId, campaign, asOf, withArchived],
    queryFn: () =>
      api.campaignReport({
        // `*`: every project of this computer, merged as the publication service merges them.
        ...(campaign === "*" ? {} : campaign ? { campaign_id: campaign } : { project_id: projectId! }),
        as_of: asOf,
        archived: withArchived ? undefined : false,
      }),
    enabled: !!projectId,
    // A report of an earlier moment does not change.
    refetchInterval: asOf ? false : 10_000,
  });
  return (
    <div className="page">
      <h1>Campaigns</h1>
      <label>
        Report on{" "}
        <select
          value={campaign}
          onChange={(e) =>
            setParams(
              (p) => {
                const next = new URLSearchParams(p);
                if (e.target.value) next.set("campaign", e.target.value);
                else next.delete("campaign");
                return next;
              },
              { replace: true },
            )
          }
        >
          <option value="">All runs of the project</option>
          <option value="*">All projects</option>
          {campaigns.data?.map((c) => (
            <option key={c.id} value={c.id}>
              {c.name}
            </option>
          ))}
        </select>
      </label>{" "}
      <AsOfPicker asOf={asOf} onChange={setAsOf} />{" "}
      <label>
        <input
          type="checkbox"
          checked={withArchived}
          onChange={(e) => {
            const on = e.target.checked;
            setWithArchived(on);
            setParams(
              (p) => {
                const next = new URLSearchParams(p);
                if (on) next.delete("archived");
                else next.set("archived", "0");
                return next;
              },
              { replace: true },
            );
          }}
        />{" "}
        Include archived runs
      </label>
      {report.error && <p role="alert">{String((report.error as Error).message)}</p>}
      {report.data ? (
        <CampaignReport
          report={report.data}
          note={asOfNote(asOf, "Live, on this computer.")}
          run={(item, label, visit) => <Link to={`/items/${item}${visit ? `?visit=${visit}` : ""}`}>{label}</Link>}
        />
      ) : (
        !report.error && <p className="muted">Loading…</p>
      )}
    </div>
  );
}

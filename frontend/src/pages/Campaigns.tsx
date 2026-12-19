import { useQuery } from "@tanstack/react-query";
import { Link, useSearchParams } from "react-router-dom";
import { api } from "../api";
import { CampaignReport } from "../execution/CampaignReport";
import { useProject } from "../project";

/** Campaign reports of the current project: live, counted as of now. */
export function Campaigns() {
  const { projectId } = useProject();
  const [params, setParams] = useSearchParams();
  const campaign = params.get("campaign") ?? "";
  const campaigns = useQuery({
    queryKey: ["campaigns", projectId],
    queryFn: () => api.campaigns(projectId!),
    enabled: !!projectId,
  });
  const report = useQuery({
    queryKey: ["report-campaign", projectId, campaign],
    queryFn: () => api.campaignReport(campaign ? { campaign_id: campaign } : { project_id: projectId! }),
    enabled: !!projectId,
    refetchInterval: 10_000,
  });
  return (
    <div className="page">
      <h1>Campaigns</h1>
      <label>
        Report on{" "}
        <select
          value={campaign}
          onChange={(e) => setParams(e.target.value ? { campaign: e.target.value } : {}, { replace: true })}
        >
          <option value="">All runs of the project</option>
          {campaigns.data?.map((c) => (
            <option key={c.id} value={c.id}>
              {c.name}
            </option>
          ))}
        </select>
      </label>
      {report.error && <p role="alert">{String((report.error as Error).message)}</p>}
      {report.data ? (
        <CampaignReport
          report={report.data}
          note="Live, on this computer."
          run={(item, label, visit) => <Link to={`/items/${item}${visit ? `?visit=${visit}` : ""}`}>{label}</Link>}
        />
      ) : (
        !report.error && <p className="muted">Loading…</p>
      )}
    </div>
  );
}

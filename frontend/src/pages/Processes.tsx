import { useRef, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link, useNavigate } from "react-router-dom";
import { api, type Format, type ProcessSummary } from "../api";
import { useProject } from "../project";
import { ErrorBox, Icon, Modal, ago } from "../util";
import { OpenRuns, PlayButton } from "../components/RunControls";

type Start = "blank" | "template" | "file";

function formatOf(fileName: string): Format {
  const ext = fileName.split(".").pop()?.toLowerCase();
  return ext === "bpmn" || ext === "xml" ? "bpmn" : ext === "json" ? "json" : "yaml";
}

function CreateDialog(props: { kind: "process" | "template"; templates: ProcessSummary[]; preset?: string; onClose: () => void }) {
  const navigate = useNavigate();
  const client = useQueryClient();
  const isTemplate = props.kind === "template";
  const { projectId, project } = useProject();
  const [start, setStart] = useState<Start>(props.preset ? "template" : isTemplate || props.templates.length === 0 ? "blank" : "template");
  const [templateId, setTemplateId] = useState(props.preset ?? props.templates[0]?.id ?? "");
  const [name, setName] = useState("");
  const [description, setDescription] = useState("");
  const [file, setFile] = useState<File | null>(null);
  const fileInput = useRef<HTMLInputElement>(null);

  const create = useMutation({
    mutationFn: async () => {
      if (start === "template") return api.processFromTemplate(templateId, name.trim(), description.trim() || undefined, projectId);
      const base = {
        name: name.trim() || undefined,
        description: description.trim() || undefined,
        is_template: isTemplate,
        project_id: isTemplate ? undefined : (projectId ?? undefined),
      };
      if (start === "file" && file) return api.processCreate({ ...base, source: await file.text(), format: formatOf(file.name) });
      return api.processCreate(base);
    },
    onSuccess: (p) => {
      void client.invalidateQueries({ queryKey: ["processes"] });
      navigate(`/processes/${p.id}`);
    },
  });
  const ready = start === "template" ? !!templateId && !!name.trim() : start === "file" ? !!file : !!name.trim();

  return (
    <Modal title={isTemplate ? "New template" : "New process"} onClose={props.onClose}>
      <form
        className="form"
        onSubmit={(e) => {
          e.preventDefault();
          if (ready) create.mutate();
        }}
      >
        {!isTemplate && project && (
          <p className="muted">
            In the project <strong>{project.name}</strong>.
          </p>
        )}
        <fieldset className="choices">
          <legend>Start from</legend>
          {!isTemplate && (
            <label className={start === "template" ? "on" : ""}>
              <input type="radio" checked={start === "template"} onChange={() => setStart("template")} disabled={props.templates.length === 0} />
              A template
            </label>
          )}
          <label className={start === "blank" ? "on" : ""}>
            <input type="radio" checked={start === "blank"} onChange={() => setStart("blank")} />
            A blank diagram
          </label>
          <label className={start === "file" ? "on" : ""}>
            <input type="radio" checked={start === "file"} onChange={() => setStart("file")} />
            A file (BPMN 2.0, YAML, JSON)
          </label>
        </fieldset>
        {start === "template" && (
          <label>
            Template
            <select value={templateId} onChange={(e) => setTemplateId(e.target.value)}>
              {props.templates.map((t) => (
                <option key={t.id} value={t.id}>
                  {t.name}
                </option>
              ))}
            </select>
          </label>
        )}
        {start === "file" && (
          <label>
            File
            <input ref={fileInput} type="file" accept=".bpmn,.xml,.yaml,.yml,.json" onChange={(e) => setFile(e.target.files?.[0] ?? null)} />
          </label>
        )}
        <label>
          Name {start === "file" && <span className="muted">(optional: taken from the file)</span>}
          <input value={name} onChange={(e) => setName(e.target.value)} placeholder={isTemplate ? "e.g. Codebase port" : "e.g. Port of the solver library"} autoFocus />
        </label>
        <label>
          Description
          <textarea value={description} onChange={(e) => setDescription(e.target.value)} rows={2} />
        </label>
        <ErrorBox error={create.error} />
        <footer>
          <button type="button" className="btn" onClick={props.onClose}>
            Cancel
          </button>
          <button className="btn primary" disabled={!ready || create.isPending}>
            Create
          </button>
        </footer>
      </form>
    </Modal>
  );
}

/** List of processes or of templates, with the ways to create one. */
export function Processes({ kind }: { kind: "process" | "template" }) {
  const { projectId, project } = useProject();
  const scope = kind === "process" ? projectId : null;
  const list = useQuery({
    queryKey: ["processes", kind, scope],
    queryFn: () => api.processes(kind, scope),
    enabled: kind === "template" || !!projectId,
  });
  const templates = useQuery({ queryKey: ["processes", "template"], queryFn: () => api.processes("template") });
  const [dialog, setDialog] = useState<{ kind: "process" | "template"; preset?: string } | null>(null);
  const isTemplate = kind === "template";

  return (
    <div className="page">
      <div className="page-head">
        <div>
          <h1>{isTemplate ? "Templates" : "Processes"}</h1>
          <p className="muted">
            {isTemplate
              ? "Reusable process definitions, shared by all projects. Create a process from one, then adapt it to the project."
              : `Each process is a mapped workflow that items are tracked through. These are the processes of ${project?.name ?? "this project"}.`}
          </p>
        </div>
        <button className="btn primary" onClick={() => setDialog({ kind })}>
          <Icon name="plus" /> {isTemplate ? "New template" : "New process"}
        </button>
      </div>
      <ErrorBox error={list.error} />
      {list.data?.length === 0 && (
        <div className="empty">
          <p>{isTemplate ? "No templates yet." : "No processes yet."}</p>
          <p className="muted">
            {isTemplate
              ? "Create one from scratch or from a file, or save an existing process as a template."
              : "Create one from a template, a blank diagram or a BPMN file."}
          </p>
        </div>
      )}
      <div className="cards">
        {list.data?.map((p) => (
          <article key={p.id} className="card">
            <Link to={`/processes/${p.id}`} className="card-title">
              {p.name}
            </Link>
            <p className="muted clamp">{p.description || "No description."}</p>
            <div className="card-meta">
              <span>{p.node_count} elements</span>
              {!isTemplate && (
                <>
                  <span>{p.item_count} items</span>
                  <span>{p.items_in_progress} in progress</span>
                  <span>{p.items_completed} completed</span>
                </>
              )}
              <span title={p.updated_at}>edited {ago(p.updated_at)}</span>
            </div>
            {!isTemplate && <OpenRuns processId={p.id} open={p.item_count - p.items_completed} />}
            <div className="card-actions">
              {!isTemplate && <PlayButton processId={p.id} />}
              <Link className="btn small" to={`/processes/${p.id}`}>
                Open
              </Link>
              {isTemplate && (
                <button className="btn small" onClick={() => setDialog({ kind: "process", preset: p.id })}>
                  <Icon name="copy" size={14} /> Create process
                </button>
              )}
            </div>
          </article>
        ))}
      </div>
      {dialog && (
        <CreateDialog kind={dialog.kind} preset={dialog.preset} templates={templates.data ?? []} onClose={() => setDialog(null)} />
      )}
    </div>
  );
}

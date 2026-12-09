import { useRef, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { api, type Doc, type Note, type Target } from "../api";
import { ErrorBox, Icon, ago, useActor } from "../util";

function bytes(n: number | null): string {
  if (n === null) return "";
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} kB`;
  return `${(n / 1024 / 1024).toFixed(1)} MB`;
}

/**
 * Notes and documents attached to one node (or, with nodeId "", to the process
 * or item itself). For an item, the definition's own attachments are listed too,
 * marked as guidance, and new ones go on the item.
 */
export function Attachments({ target, nodeId, label }: { target: { process_id: string } | { item_id: string }; nodeId: string; label: string }) {
  const client = useQueryClient();
  const [actor] = useActor();
  const full: Target = { ...target, node_id: nodeId };
  const onItem = "item_id" in target;
  const key = [onItem ? "item" : "process", onItem ? target.item_id : target.process_id, nodeId];
  const notes = useQuery({ queryKey: ["notes", ...key], queryFn: () => api.notes(full) });
  const docs = useQuery({ queryKey: ["documents", ...key], queryFn: () => api.documents(full) });

  const [body, setBody] = useState("");
  const [linkOpen, setLinkOpen] = useState(false);
  const [url, setUrl] = useState("");
  const [linkName, setLinkName] = useState("");
  const fileInput = useRef<HTMLInputElement>(null);

  // Badges on the diagram come from the process and item queries.
  const refresh = () => {
    void client.invalidateQueries({ queryKey: ["notes"] });
    void client.invalidateQueries({ queryKey: ["documents"] });
    void client.invalidateQueries({ queryKey: ["process"] });
    void client.invalidateQueries({ queryKey: ["item"] });
  };
  const addNote = useMutation({
    mutationFn: () => api.noteAdd(full, body.trim(), actor || undefined),
    onSuccess: () => {
      setBody("");
      refresh();
    },
  });
  const addLink = useMutation({
    mutationFn: () => api.documentAddLink(full, url.trim(), linkName.trim(), actor || undefined),
    onSuccess: () => {
      setUrl("");
      setLinkName("");
      setLinkOpen(false);
      refresh();
    },
  });
  const upload = useMutation({
    mutationFn: async (files: File[]) => {
      for (const f of files) await api.documentUpload(full, f, actor || undefined);
    },
    onSettled: refresh,
  });
  const removeNote = useMutation({ mutationFn: (n: Note) => api.noteDelete(n.id), onSuccess: refresh });
  const removeDoc = useMutation({ mutationFn: (d: Doc) => api.documentDelete(d.id), onSuccess: refresh });

  const scopeTag = (scope: string) =>
    onItem && scope === "process" ? <span className="tag" title="Attached to the process definition; shown for every item">guidance</span> : null;

  return (
    <div className="attachments">
      <section>
        <h4>
          <Icon name="note" /> Notes <span className="count">{notes.data?.length ?? 0}</span>
        </h4>
        <ul className="note-list">
          {notes.data?.map((n) => (
            <li key={n.id} className={n.scope === "process" && onItem ? "guidance" : ""}>
              <p>{n.body}</p>
              <footer>
                {scopeTag(n.scope)}
                <span>{n.author || "unknown"}</span>
                <span title={n.created_at}>{ago(n.created_at)}</span>
                <button className="icon-btn" title="Delete note" onClick={() => confirm("Delete this note?") && removeNote.mutate(n)}>
                  <Icon name="trash" size={14} />
                </button>
              </footer>
            </li>
          ))}
        </ul>
        <form
          className="note-form"
          onSubmit={(e) => {
            e.preventDefault();
            if (body.trim()) addNote.mutate();
          }}
        >
          <textarea
            value={body}
            onChange={(e) => setBody(e.target.value)}
            placeholder={`Add a note to ${label}…`}
            rows={2}
            aria-label={`Note for ${label}`}
          />
          <button className="btn small" disabled={!body.trim() || addNote.isPending}>
            Add note
          </button>
        </form>
        <ErrorBox error={addNote.error ?? removeNote.error ?? notes.error} />
      </section>

      <section>
        <h4>
          <Icon name="clip" /> Documents <span className="count">{docs.data?.length ?? 0}</span>
        </h4>
        <ul className="doc-list">
          {docs.data?.map((d) => (
            <li key={d.id}>
              <a href={api.documentUrl(d)} target="_blank" rel="noreferrer" title={d.description || d.name}>
                <Icon name={d.kind === "link" ? "external" : "download"} size={14} />
                <span className="doc-name">{d.name}</span>
              </a>
              <footer>
                {scopeTag(d.scope)}
                <span>{d.kind === "link" ? "link" : bytes(d.size)}</span>
                <span>{d.author || "unknown"}</span>
                <span title={d.created_at}>{ago(d.created_at)}</span>
                <button
                  className="icon-btn"
                  title="Delete document"
                  onClick={() => confirm(`Delete '${d.name}'?`) && removeDoc.mutate(d)}
                >
                  <Icon name="trash" size={14} />
                </button>
              </footer>
            </li>
          ))}
        </ul>
        <div className="doc-actions">
          <input
            ref={fileInput}
            type="file"
            multiple
            hidden
            onChange={(e) => {
              const files = Array.from(e.target.files ?? []);
              if (files.length) upload.mutate(files);
              e.target.value = "";
            }}
          />
          <button className="btn small" onClick={() => fileInput.current?.click()} disabled={upload.isPending}>
            <Icon name="upload" size={14} /> {upload.isPending ? "Uploading…" : "Upload file"}
          </button>
          <button className="btn small" onClick={() => setLinkOpen((v) => !v)}>
            <Icon name="link" size={14} /> Add link
          </button>
        </div>
        {linkOpen && (
          <form
            className="link-form"
            onSubmit={(e) => {
              e.preventDefault();
              if (url.trim()) addLink.mutate();
            }}
          >
            <input value={url} onChange={(e) => setUrl(e.target.value)} placeholder="https://…" aria-label="Document URL" autoFocus />
            <input value={linkName} onChange={(e) => setLinkName(e.target.value)} placeholder="Title (optional)" aria-label="Document title" />
            <button className="btn small primary" disabled={!url.trim() || addLink.isPending}>
              Attach link
            </button>
          </form>
        )}
        <ErrorBox error={upload.error ?? addLink.error ?? removeDoc.error ?? docs.error} />
      </section>
    </div>
  );
}

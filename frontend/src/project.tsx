import { createContext, useContext, useEffect, useState, type ReactNode } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { api, type Project } from "./api";
import { ErrorBox, Modal } from "./util";

interface ProjectState {
  /** The project the pages show and create in; null until the projects are known. */
  projectId: string | null;
  project: Project | null;
  projects: Project[];
  setProjectId: (id: string) => void;
}

const ProjectContext = createContext<ProjectState>({ projectId: null, project: null, projects: [], setProjectId: () => {} });

const KEY = "tracegate.project";

/** Holds the project chosen in this browser (remembered), or the workspace's default one. */
export function ProjectProvider({ children }: { children: ReactNode }) {
  const list = useQuery({ queryKey: ["projects"], queryFn: api.projects });
  const [chosen, setChosen] = useState<string | null>(() => {
    try {
      return localStorage.getItem(KEY);
    } catch {
      return null;
    }
  });
  useEffect(() => {
    try {
      if (chosen) localStorage.setItem(KEY, chosen);
    } catch {
      /* storage unavailable: the choice just is not remembered */
    }
  }, [chosen]);
  const projects = list.data?.projects ?? [];
  const project = projects.find((p) => p.id === chosen) ?? projects.find((p) => p.id === list.data?.default_project_id) ?? null;
  return (
    <ProjectContext.Provider value={{ projectId: project?.id ?? null, project, projects, setProjectId: setChosen }}>
      {children}
    </ProjectContext.Provider>
  );
}

export function useProject(): ProjectState {
  return useContext(ProjectContext);
}

function NewProjectDialog({ onClose }: { onClose: () => void }) {
  const client = useQueryClient();
  const { setProjectId } = useProject();
  const [name, setName] = useState("");
  const create = useMutation({
    mutationFn: () => api.projectCreate(name.trim()),
    onSuccess: (p) => {
      void client.invalidateQueries({ queryKey: ["projects"] });
      setProjectId(p.id);
      onClose();
    },
  });
  return (
    <Modal title="New project" onClose={onClose}>
      <form
        className="form"
        onSubmit={(e) => {
          e.preventDefault();
          if (name.trim()) create.mutate();
        }}
      >
        <p className="muted">A project owns its processes and the items tracked through them. Templates are shared by all projects.</p>
        <label>
          Name
          <input value={name} onChange={(e) => setName(e.target.value)} placeholder="e.g. Solver port" autoFocus />
        </label>
        <ErrorBox error={create.error} />
        <footer>
          <button type="button" className="btn" onClick={onClose}>
            Cancel
          </button>
          <button className="btn primary" disabled={!name.trim() || create.isPending}>
            Create
          </button>
        </footer>
      </form>
    </Modal>
  );
}

/** Picks the project the pages show; offers to create one. */
export function ProjectSwitcher() {
  const { projectId, projects, setProjectId } = useProject();
  const [creating, setCreating] = useState(false);
  return (
    <>
      <label className="project-switch" title="The project whose processes and items are shown">
        <span>Project</span>
        <select
          value={projectId ?? ""}
          aria-label="Project"
          onChange={(e) => (e.target.value === "+" ? setCreating(true) : setProjectId(e.target.value))}
        >
          {projects.map((p) => (
            <option key={p.id} value={p.id}>
              {p.name}
            </option>
          ))}
          <option value="+">New project…</option>
        </select>
      </label>
      {creating && <NewProjectDialog onClose={() => setCreating(false)} />}
    </>
  );
}

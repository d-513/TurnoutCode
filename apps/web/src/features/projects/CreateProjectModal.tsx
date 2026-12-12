import { useState, type FormEvent } from "react";
import { errorMessage } from "../../api/client";
import { createProject } from "../../store/app";
import { Button, ErrorLine, Field, Input, Modal } from "../../components/ui";
import { navigate } from "../../lib/router";

/** Derive a project name from a git URL: `git@github.com:acme/api.git` → `api`. */
export function nameFromOrigin(url: string): string {
  const m = url.trim().replace(/\/+$/, "").replace(/\.git$/, "").match(/[/:]([^/:]+)$/);
  return m ? m[1] : "";
}

export function CreateProjectModal({ onClose }: { onClose: () => void }) {
  const [origin, setOrigin] = useState("");
  const [name, setName] = useState("");
  const [nameTouched, setNameTouched] = useState(false);
  const [branch, setBranch] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const effectiveName = nameTouched ? name : nameFromOrigin(origin);

  async function submit(e: FormEvent) {
    e.preventDefault();
    setBusy(true);
    setError(null);
    try {
      const p = await createProject({
        name: effectiveName.trim(),
        origin_url: origin.trim() || null,
        default_branch: branch.trim() || null,
      });
      onClose();
      navigate({ name: "project", projectId: p.id });
    } catch (err) {
      setError(errorMessage(err));
    } finally {
      setBusy(false);
    }
  }

  return (
    <Modal
      title="New project"
      onClose={onClose}
      footer={
        <>
          <Button variant="ghost" onClick={onClose}>
            Cancel
          </Button>
          <Button variant="primary" type="submit" form="create-project" busy={busy} disabled={!effectiveName.trim()}>
            Create project
          </Button>
        </>
      }
    >
      <form id="create-project" onSubmit={submit}>
        <ErrorLine error={error} />
        <Field label="Origin URL" hint="GitHub or any Git remote. Leave empty for a fresh local repository.">
          {(id) => (
            <Input
              id={id}
              className="font-mono"
              placeholder="git@github.com:acme/api.git"
              value={origin}
              onChange={(e) => setOrigin(e.target.value)}
            />
          )}
        </Field>
        <Field label="Name">
          {(id) => (
            <Input
              id={id}
              placeholder="api"
              value={effectiveName}
              onChange={(e) => {
                setNameTouched(true);
                setName(e.target.value);
              }}
            />
          )}
        </Field>
        <Field label="Default branch" hint="Detected from origin when empty.">
          {(id) => <Input id={id} className="font-mono" placeholder="main" value={branch} onChange={(e) => setBranch(e.target.value)} />}
        </Field>
      </form>
    </Modal>
  );
}

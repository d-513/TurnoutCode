// Settings → Hub → SSH key for Git: the one key the Hub's own `git` uses for origins over ssh.
// Made on the Hub or pasted; only the public half ever comes back.
import { useEffect, useState } from "react";
import type { GitSshKey as Key } from "../../bindings";
import { api, errorMessage } from "../../api/client";
import { copyText } from "../../lib/clipboard";
import { Button, ErrorLine, Modal, Skeleton } from "../../components/ui";
import { Field, TextArea } from "../../components/form";
import { notify } from "../../store/app";

export function GitSshKey() {
  // undefined = loading, null = none.
  const [key, setKey] = useState<Key | null | undefined>(undefined);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState<"make" | "remove" | null>(null);
  const [dialog, setDialog] = useState<"paste" | "make" | "remove" | null>(null);

  useEffect(() => {
    api.gitSshKey().then(setKey, (e) => setError(errorMessage(e)));
  }, []);

  const make = async () => {
    setBusy("make");
    setError(null);
    try {
      setKey(await api.setGitSshKey({ private_key: null }));
      setDialog(null);
    } catch (e) {
      setError(errorMessage(e));
      setDialog(null);
    } finally {
      setBusy(null);
    }
  };

  const remove = async () => {
    setBusy("remove");
    try {
      await api.deleteGitSshKey();
      setKey(null);
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setBusy(null);
      setDialog(null);
    }
  };

  const copy = (k: Key) => copyText(k.public_key).then((ok) => notify(ok ? "info" : "error", ok ? "Public key copied" : "This browser doesn't allow copying here"));

  return (
    <section className="mb-8" aria-label="SSH key for Git">
      <div className="mb-3">
        <h2 className="text-sm font-semibold text-fg">SSH key for Git</h2>
        <p className="mt-0.5 text-xs leading-relaxed text-muted">
          The key the Hub uses to fetch from and push to origins over ssh (<span className="font-mono">git@…</span> addresses). Without one it uses the
          ssh setup of the user it runs as. Agents never get it.
        </p>
      </div>
      <ErrorLine error={error} />
      {key === undefined ? (
        <Skeleton className="h-4 w-64 rounded" />
      ) : key === null ? (
        <div className="flex flex-wrap items-center gap-2 border-y border-line py-3">
          <span className="mr-auto text-xs text-muted">No key yet.</span>
          <Button size="sm" variant="ghost" onClick={() => setDialog("paste")}>
            Paste a private key
          </Button>
          <Button size="sm" busy={busy === "make"} onClick={() => void make()}>
            Make a key
          </Button>
        </div>
      ) : (
        <div className="border-y border-line py-3">
          <p className="font-mono text-xs break-all text-fg">{key.public_key}</p>
          <p className="mt-1 font-mono text-2xs text-faint">{key.fingerprint}</p>
          <p className="mt-2 text-xs leading-relaxed text-muted">
            Add this public key to your account on the Git host (GitHub: Settings → SSH and GPG keys). A deploy key works too, but GitHub allows one
            repository per deploy key.
          </p>
          <div className="mt-3 flex flex-wrap items-center gap-1">
            <Button size="sm" onClick={() => void copy(key)}>
              Copy public key
            </Button>
            <Button size="sm" variant="ghost" onClick={() => setDialog("make")}>
              Make a new one
            </Button>
            <Button size="sm" variant="ghost" onClick={() => setDialog("paste")}>
              Paste another
            </Button>
            <Button size="sm" variant="ghost" onClick={() => setDialog("remove")}>
              Remove
            </Button>
          </div>
        </div>
      )}

      {dialog === "paste" ? (
        <PasteKey
          replaces={!!key}
          onClose={() => setDialog(null)}
          onSaved={(k) => {
            setKey(k);
            setError(null);
            setDialog(null);
          }}
        />
      ) : null}
      {dialog === "make" ? (
        <Modal
          title="Make a new key?"
          size="sm"
          description="The current key stops working for the Hub at once. Add the new public key to your Git hosts before the next fetch or push."
          onClose={() => setDialog(null)}
          footer={
            <>
              <Button variant="ghost" onClick={() => setDialog(null)}>
                Keep it
              </Button>
              <Button variant="primary" busy={busy === "make"} onClick={() => void make()}>
                Make a new key
              </Button>
            </>
          }
        >
          {null}
        </Modal>
      ) : null}
      {dialog === "remove" ? (
        <Modal
          title="Remove the SSH key?"
          size="sm"
          description="The Hub goes back to the ssh setup of the user it runs as. Origins that only accepted this key stop working for it."
          onClose={() => setDialog(null)}
          footer={
            <>
              <Button variant="ghost" onClick={() => setDialog(null)}>
                Keep it
              </Button>
              <Button variant="danger" busy={busy === "remove"} onClick={() => void remove()}>
                Remove
              </Button>
            </>
          }
        >
          {null}
        </Modal>
      ) : null}
    </section>
  );
}

function PasteKey({ replaces, onClose, onSaved }: { replaces: boolean; onClose: () => void; onSaved: (k: Key) => void }) {
  const [text, setText] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const save = async () => {
    setBusy(true);
    setError(null);
    try {
      onSaved(await api.setGitSshKey({ private_key: text }));
    } catch (e) {
      setError(errorMessage(e));
      setBusy(false);
    }
  };
  return (
    <Modal
      title="Paste a private key"
      onClose={onClose}
      footer={
        <>
          <Button variant="ghost" onClick={onClose}>
            Cancel
          </Button>
          <Button variant="primary" busy={busy} disabled={!text.trim()} onClick={() => void save()}>
            {replaces ? "Replace the key" : "Use this key"}
          </Button>
        </>
      }
    >
      <Field
        label="Private key"
        hint="The whole file, from -----BEGIN to the END line, without a passphrase. It stays on the Hub and is never shown again."
        error={error}
        className="mb-0"
      >
        <TextArea mono rows={8} value={text} onValue={setText} spellCheck={false} autoComplete="off" placeholder="-----BEGIN OPENSSH PRIVATE KEY-----" />
      </Field>
    </Modal>
  );
}

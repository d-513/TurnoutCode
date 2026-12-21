// Settings → Voice (`#/settings/voice`): the Hub's cloud provider for every device, and this device's own choice with
// the local model.
import { useCallback, useEffect, useRef, useState } from "react";
import type { VoiceProvider, VoiceSettings as HubVoice } from "../../bindings";
import { api, errorMessage } from "../../api/client";
import { NEEDS_HUB, onHubBack, useHubLink } from "../../api/hub";
import { Button, ErrorLine, Skeleton } from "../../components/ui";
import { FieldRow, FormActions, RadioCards, SecretInput, Select, SwitchRow, TextField } from "../../components/form";
import { notify } from "../../store/app";
import { Group } from "../settings/parts";
import { megabytes } from "../blocks/attach";
import { loadHubVoice, setHubVoice, useHubVoice } from "./hub";
import { checkModel, downloadModel, localSupported, removeModel, useModelState } from "./local";
import { LOCAL_MODELS, modelLabel, type LocalModelId } from "./models";
import { setVoicePrefs, useVoicePrefs } from "./prefs";
import { DICTATE_SHORTCUT } from "./MicButton";
import { useVoiceChoice } from "./useDictation";
import type { VoiceMode } from "./select";

export function VoiceSettings() {
  return (
    <>
      <HubVoiceSettings />
      <DeviceVoiceSettings />
    </>
  );
}

type Draft = { provider: VoiceProvider | "off"; model: string; language: string; key: string };

const draftOf = (v: HubVoice): Draft => ({ provider: v.provider ?? "off", model: v.model, language: v.language ?? "", key: "" });

function HubVoiceSettings() {
  const offline = useHubLink().state === "offline";
  const hub = useHubVoice();
  const [draft, setDraft] = useState<Draft | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const dirtyRef = useRef(false);

  const load = useCallback(() => {
    void loadHubVoice(true).then((v) => {
      if (v) {
        setDraft(draftOf(v));
        setError(null);
      } else {
        setError("Couldn't load the Hub's voice settings");
      }
    });
  }, []);
  useEffect(() => {
    load();
    return onHubBack(() => {
      if (!dirtyRef.current) load();
    });
  }, [load]);

  if (!hub || !draft) {
    return error ? <ErrorLine error={error} /> : <Skeleton className="mb-12 h-40 rounded-xl" />;
  }

  const provider = draft.provider === "off" ? null : draft.provider;
  const info = hub.providers.find((p) => p.provider === provider);
  const sameProvider = provider === (hub.provider ?? null);
  const needsKey = !!provider && !draft.key.trim() && !(sameProvider && hub.key_set);
  const dirty =
    draft.provider !== (hub.provider ?? "off") ||
    (!!provider && (draft.model.trim() !== hub.model || draft.language.trim() !== (hub.language ?? "") || !!draft.key.trim()));
  dirtyRef.current = dirty;

  const save = async () => {
    setSaving(true);
    setError(null);
    try {
      const v = await api.saveVoice({
        provider,
        model: draft.model.trim(),
        language: draft.language.trim() || null,
        ...(draft.key.trim() ? { key: draft.key.trim() } : {}),
      });
      setHubVoice(v);
      setDraft(draftOf(v));
      notify("info", "Voice settings saved");
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setSaving(false);
    }
  };

  return (
    <form
      noValidate
      onSubmit={(e) => {
        e.preventDefault();
        if (dirty && !offline && !needsKey && !saving) void save();
      }}
    >
      <ErrorLine error={error} />
      <Group
        id="voice.hub"
        title="Cloud transcription on the Hub"
        description="One provider for every device. Recordings go through the Hub, so the key never leaves it. Without one, devices use their local model."
      >
        <FieldRow label="Provider">
          <Select<Draft["provider"]>
            label="Provider"
            value={draft.provider}
            onChange={(p) =>
              setDraft((d) => d && { ...d, provider: p, model: p === hub.provider ? hub.model : "", key: "" })
            }
            options={[
              { value: "off", label: "None", hint: "Devices transcribe locally" },
              ...hub.providers.map((p) => ({ value: p.provider, label: p.label })),
            ]}
          />
        </FieldRow>
        {provider && info ? (
          <>
            <FieldRow
              wide
              label="API key"
              hint={
                <>
                  Stored encrypted on the Hub.{" "}
                  <a className="underline" href={info.keys_url} target="_blank" rel="noreferrer">
                    Get a key
                  </a>
                </>
              }
              error={needsKey && dirty ? "A key is needed for this provider" : null}
            >
              <SecretInput
                what="key"
                value={draft.key}
                placeholder={sameProvider && hub.key_set ? "Set (type to replace)" : "Paste the key"}
                onValue={(key) => setDraft((d) => d && { ...d, key })}
              />
            </FieldRow>
            <FieldRow label="Model" hint={`Suggested: ${info.models.join(", ")}`}>
              <TextField mono value={draft.model} placeholder={info.models[0]} onValue={(model) => setDraft((d) => d && { ...d, model })} />
            </FieldRow>
            <FieldRow label="Language" hint="A code like en, de or pt-br. Empty: the provider recognises it. Local models use it too.">
              <TextField mono className="sm:max-w-40" value={draft.language} placeholder="auto" onValue={(language) => setDraft((d) => d && { ...d, language })} />
            </FieldRow>
          </>
        ) : null}
        {dirty || hub.ready || error ? (
          <FormActions
            className="py-3"
            status={error ? <span role="alert" className="text-err">{error}</span> : dirty ? "Unsaved changes" : hub.ready ? `${hub.providers.find((p) => p.provider === hub.provider)?.label} is ready` : null}
          >
            {dirty ? (
              <>
                <Button variant="ghost" disabled={saving} onClick={() => setDraft(draftOf(hub))}>
                  Discard
                </Button>
                <Button type="submit" variant="primary" busy={saving} disabled={offline || needsKey} title={offline ? NEEDS_HUB : undefined}>
                  Save
                </Button>
              </>
            ) : null}
          </FormActions>
        ) : null}
      </Group>
    </form>
  );
}

function DeviceVoiceSettings() {
  const prefs = useVoicePrefs();
  const hub = useHubVoice();
  const choice = useVoiceChoice();
  const cloud = hub?.ready ? hub.providers.find((p) => p.provider === hub.provider)?.label : null;
  const now =
    choice.engine === "cloud"
      ? `Dictation uses ${cloud ?? "the Hub's provider"}.`
      : choice.engine === "local"
        ? `Dictation uses ${modelLabel(prefs.model)} on this device.`
        : choice.engine === "browser"
          ? "Dictation uses the browser's own speech recognition."
          : `${"why" in choice ? choice.why : ""}.`;
  return (
    <Group id="voice.device" title="This device" description={`Kept in this browser or app only. Dictate with the mic in a message bar, or ${DICTATE_SHORTCUT}; hold to talk.`}>
      <FieldRow wide group label="Dictation" hint={now}>
        <RadioCards<VoiceMode>
          label="Dictation"
          value={prefs.mode}
          onChange={(mode) => setVoicePrefs({ mode })}
          options={[
            { value: "hub", title: "Like the Hub", description: "The Hub's provider; without one, the local model or the browser's own" },
            { value: "cloud", title: "Cloud", description: cloud ? `Always ${cloud}, through the Hub` : "The Hub has no provider yet" },
            { value: "local", title: "Local", description: "Nothing leaves this device" },
          ]}
        />
      </FieldRow>
      <SwitchRow
        className="py-3.5"
        title="Insert while I talk"
        description="Text goes into the message at every pause, while you keep talking. Off: it goes in all at once when you stop. Silence is never sent."
        checked={prefs.live}
        onChange={(live) => setVoicePrefs({ live })}
      />
      <LocalModel model={prefs.model} />
    </Group>
  );
}

function LocalModel({ model }: { model: LocalModelId }) {
  const state = useModelState(model);
  const supported = localSupported();
  useEffect(() => {
    void checkModel(model);
  }, [model]);
  const status = !supported
    ? "This page can't run a local model (it needs WebAssembly and https or localhost)."
    : state.state === "ready"
      ? "Downloaded."
      : state.state === "downloading"
        ? state.total
          ? `Downloading, ${megabytes(state.loaded)} of ${megabytes(state.total)}`
          : "Downloading…"
        : state.state === "failed"
          ? `Download failed: ${state.message}`
          : `Not downloaded (${LOCAL_MODELS.find((m) => m.id === model)?.size}).`;
  return (
    <FieldRow
      wide
      label="Local model"
      hint={`Whisper, run in this page on the CPU and downloaded from Hugging Face once. ${status}`}
      action={
        !supported ? null : state.state === "ready" ? (
          <Button variant="ghost" onClick={() => void removeModel(model)}>
            Remove
          </Button>
        ) : (
          <Button busy={state.state === "downloading"} disabled={state.state === "unknown"} onClick={() => downloadModel(model)}>
            Download
          </Button>
        )
      }
    >
      <Select<LocalModelId>
        label="Local model"
        value={model}
        onChange={(m) => setVoicePrefs({ model: m })}
        options={LOCAL_MODELS.map((m) => ({ value: m.id, label: `${m.label}, ${m.size}`, hint: m.hint }))}
      />
    </FieldRow>
  );
}

// The Code page's editor for one artifact. Loaded only when a file is edited.
import { useEffect, useLayoutEffect, useRef } from "react";
import { Prec, EditorState } from "@codemirror/state";
import { EditorView, keymap } from "@codemirror/view";
import { baseSetup, External, fitTo, setAccess, textChange } from "../code/editor/setup";
import "../code/code.css";

export type TextEditorProps = {
  path: string;
  text: string;
  readOnly?: boolean;
  touch: boolean;
  onChange: (text: string) => void;
  /** Mod-S. */
  onSave?: () => void;
  autoFocus?: boolean;
};

export default function TextEditor(p: TextEditorProps) {
  const parent = useRef<HTMLDivElement>(null);
  const view = useRef<EditorView | null>(null);
  const handlers = useRef(p);
  useLayoutEffect(() => {
    handlers.current = p;
  });

  useLayoutEffect(() => {
    const v = new EditorView({
      parent: parent.current!,
      state: EditorState.create({
        doc: p.text,
        extensions: [
          baseSetup(p.touch),
          Prec.highest(keymap.of([{ key: "Mod-s", preventDefault: true, run: () => (handlers.current.onSave?.(), true) }])),
          EditorView.updateListener.of((u) => {
            if (u.docChanged && !u.transactions.some((t) => t.annotation(External))) handlers.current.onChange(u.state.doc.toString());
          }),
        ],
      }),
    });
    view.current = v;
    const { effects } = fitTo(p.path, p.text, (late) => late && view.current?.dispatch({ effects: late }));
    v.dispatch({ effects: [...effects, setAccess(!!p.readOnly, !p.readOnly)] });
    if (p.autoFocus && !p.touch) v.focus();
    return () => {
      v.destroy();
      view.current = null;
    };
  }, [p.path]);

  // Somebody else's version, or a reload.
  useEffect(() => {
    const v = view.current!;
    const changes = textChange(v.state, p.text);
    if (changes) v.dispatch({ changes, annotations: External.of(true) });
  }, [p.text]);

  useEffect(() => {
    view.current!.dispatch({ effects: setAccess(!!p.readOnly, !p.readOnly) });
  }, [p.readOnly]);

  return <div ref={parent} className="code-editor flex min-h-0 flex-1 flex-col [&_.cm-editor]:min-h-0 [&_.cm-editor]:flex-1" data-testid="artifact-editor" />;
}

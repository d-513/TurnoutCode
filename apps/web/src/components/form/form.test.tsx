import { describe, expect, it, vi } from "vitest";
import { fireEvent, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { useState } from "react";
import {
  Checkbox,
  CodeInput,
  Field,
  FileInput,
  KeyValueList,
  NumberInput,
  parseEnv,
  parseProblem,
  PathInput,
  PromptArea,
  RadioCards,
  SearchInput,
  SecretInput,
  Select,
  SwitchRow,
  TextField,
  type KeyValue,
} from ".";
import { pick } from "../../test/fixtures";

const input = (name: string) => screen.getByLabelText(name) as HTMLInputElement;
const describedBy = (el: HTMLElement) =>
  (el.getAttribute("aria-describedby") ?? "").split(" ").filter(Boolean).map((id) => document.getElementById(id)?.textContent).join(" ");

describe("Field", () => {
  it("names the control, describes it and marks it invalid", () => {
    const { rerender } = render(
      <Field label="Name" hint="Lowercase">
        <TextField />
      </Field>,
    );
    expect(describedBy(input("Name"))).toBe("Lowercase");
    rerender(
      <Field label="Name" hint="Lowercase" error="Taken" optional>
        {(id) => <TextField id={id} />}
      </Field>,
    );
    expect(describedBy(input("Name"))).toBe("Taken");
    expect(input("Name").getAttribute("aria-invalid")).toBe("true");
  });
});

describe("text controls", () => {
  it("SearchInput: Esc clears, then lets Esc through", async () => {
    const outer = vi.fn();
    function Demo() {
      const [q, setQ] = useState("");
      return (
        <div onKeyDown={outer}>
          <SearchInput aria-label="Find" value={q} onValue={setQ} />
        </div>
      );
    }
    render(<Demo />);
    await userEvent.type(input("Find"), "ab");
    outer.mockClear();
    await userEvent.keyboard("{Escape}");
    expect(input("Find").value).toBe("");
    expect(outer).not.toHaveBeenCalled();
    await userEvent.keyboard("{Escape}");
    expect(outer).toHaveBeenCalledOnce();
    await userEvent.type(input("Find"), "x");
    await userEvent.click(screen.getByRole("button", { name: "Clear" }));
    expect(input("Find").value).toBe("");
    expect(document.activeElement).toBe(input("Find"));
  });

  it("SecretInput: hidden until shown, trims what is pasted", async () => {
    function Demo() {
      const [v, setV] = useState("");
      return <SecretInput aria-label="Token" what="token" value={v} onValue={setV} />;
    }
    render(<Demo />);
    expect(input("Token").type).toBe("password");
    expect(input("Token").autocomplete).toBe("off");
    await userEvent.click(input("Token"));
    await userEvent.paste("  sk-123\n");
    expect(input("Token").value).toBe("sk-123");
    await userEvent.click(screen.getByRole("button", { name: "Show token" }));
    expect(input("Token").type).toBe("text");
  });

  it("NumberInput: steps, stays in range, allows empty", async () => {
    const seen = vi.fn();
    function Demo() {
      const [v, setV] = useState<number | null>(20);
      return <NumberInput aria-label="Poll" label="poll" min={10} max={40} step={10} value={v} onValue={(n) => (seen(n), setV(n))} />;
    }
    render(<Demo />);
    await userEvent.click(screen.getByRole("button", { name: "Increase poll" }));
    await userEvent.click(screen.getByRole("button", { name: "Increase poll" }));
    expect(input("Poll").value).toBe("40");
    expect((screen.getByRole("button", { name: "Increase poll" }) as HTMLButtonElement).disabled).toBe(true);
    await userEvent.clear(input("Poll"));
    expect(seen).toHaveBeenLastCalledWith(null);
    await userEvent.type(input("Poll"), "5");
    expect(input("Poll").getAttribute("aria-invalid")).toBe("true");
    await userEvent.tab();
    expect(input("Poll").value).toBe("10");
  });

  it("PathInput has a browse button; PromptArea sends on Enter only", async () => {
    const browse = vi.fn();
    const send = vi.fn();
    function Demo() {
      const [v, setV] = useState("");
      return (
        <>
          <PathInput aria-label="Folder" defaultValue="/a" onBrowse={browse} />
          <PromptArea value={v} onValue={setV} onSubmit={send} />
        </>
      );
    }
    render(<Demo />);
    await userEvent.click(screen.getByRole("button", { name: "Browse…" }));
    expect(browse).toHaveBeenCalledOnce();
    await userEvent.type(input("Prompt"), "a{Shift>}{Enter}{/Shift}b");
    expect(send).not.toHaveBeenCalled();
    expect(input("Prompt").value).toBe("a\nb");
    await userEvent.keyboard("{Enter}");
    expect(send).toHaveBeenCalledOnce();
  });

  it("PromptArea: on a phone Return starts a new line and the button sends", async () => {
    vi.spyOn(window, "matchMedia").mockImplementation((q: string) => ({ matches: q.includes("hover: none"), media: q }) as MediaQueryList);
    const send = vi.fn();
    function Demo() {
      const [v, setV] = useState("");
      return <PromptArea value={v} onValue={setV} onSubmit={send} />;
    }
    render(<Demo />);
    expect(input("Prompt").getAttribute("enterkeyhint")).toBe("enter");
    await userEvent.type(input("Prompt"), "a{Enter}b");
    expect(send).not.toHaveBeenCalled();
    expect(input("Prompt").value).toBe("a\nb");
  });
});

describe("choices", () => {
  it("are native inputs with a name and a description", async () => {
    const onKind = vi.fn();
    const onCheck = vi.fn();
    const onSwitch = vi.fn();
    render(
      <>
        <Checkbox label="All" description="Every file" checked={false} indeterminate onValue={onCheck} />
        <RadioCards label="Kind" value="a" onChange={onKind} options={[{ value: "a", title: "VM" }, { value: "b", title: "Container", description: "Fast" }]} />
        <SwitchRow title="Run chats" description="Here" checked={false} onChange={onSwitch} />
      </>,
    );
    const all = screen.getByRole("checkbox", { name: "All" }) as HTMLInputElement;
    expect(all.indeterminate).toBe(true);
    await userEvent.click(screen.getByText("Every file"));
    expect(onCheck).toHaveBeenCalledWith(true);
    const container = screen.getByRole("radio", { name: "Container" });
    expect(describedBy(container)).toBe("Fast");
    await userEvent.click(container);
    expect(onKind).toHaveBeenCalledWith("b");
    await userEvent.click(screen.getByText("Here"));
    expect(onSwitch).toHaveBeenCalledWith(true);
    expect(screen.getByRole("switch", { name: "Run chats" })).toBeTruthy();
  });

  it("Select shows a placeholder, picks by mouse and by typing", async () => {
    const seen = vi.fn();
    function Demo() {
      const [v, setV] = useState<string | null>(null);
      return (
        <Field label="Model" error="Pick one">
          <Select label="Model" value={v} onChange={(x) => (seen(x), setV(x))} options={["Alpha", "Beta", "Gamma"].map((l) => ({ value: l, label: l }))} />
        </Field>
      );
    }
    render(<Demo />);
    const button = screen.getByRole("button", { name: /^Model: / });
    expect(button.textContent).toBe("Choose…");
    expect(button.getAttribute("aria-invalid")).toBe("true");
    await pick("Model", "Beta");
    expect(seen).toHaveBeenLastCalledWith("Beta");
    expect(document.activeElement).toBe(button);
    await userEvent.keyboard("{ArrowDown}g{Enter}");
    expect(seen).toHaveBeenLastCalledWith("Gamma");
  });
});

describe("KeyValueList", () => {
  it("parses a pasted .env and flags bad names", async () => {
    let rows: KeyValue[] = [];
    function Demo() {
      const [r, setR] = useState<KeyValue[]>([{ key: "", value: "" }]);
      rows = r;
      return <KeyValueList rows={r} onChange={setR} />;
    }
    render(<Demo />);
    await userEvent.click(input("Name 1"));
    await userEvent.paste('# keys\nexport A=1\nB="two words" # note\n');
    expect(rows).toEqual([{ key: "A", value: "1" }, { key: "B", value: "two words" }]);
    await userEvent.click(screen.getByRole("button", { name: "Add variable" }));
    await userEvent.type(input("Name 3"), "A");
    expect(screen.getByText("A is already in the list")).toBeTruthy();
    await userEvent.click(screen.getAllByRole("button", { name: "Remove A" })[1]);
    expect(rows).toHaveLength(2);
    expect(parseEnv("just text")).toBeNull();
  });
});

describe("CodeInput", () => {
  it("says what is wrong and where", () => {
    expect(parseProblem('{"a": 1}', "json")).toBeNull();
    expect(parseProblem('{\n  "a": 1,\n}', "json")?.line).toBe(3);
    expect(parseProblem('{\n  "a": 1', "json")?.line).toBe(2);
    const toml = '# c\n[mcp."x y"]\na.b = "1" # n\nlist = [\n  "a",\n]\ntext = """\nfree = \' text\n"""\n[[t]]\nd = { e = 1 }\n';
    expect(parseProblem(toml, "toml")).toBeNull();
    expect(parseProblem("a = 1\nnope", "toml")?.line).toBe(2);
    expect(parseProblem('a = "1', "toml")?.line).toBe(1);
    expect(parseProblem("a = [1", "toml")?.line).toBe(1);
  });

  it("shows the problem, then the caller's own check", () => {
    const { rerender } = render(<CodeInput aria-label="Config" language="json" value="{" onChange={() => {}} />);
    expect(screen.getByText(/^Line 1: /)).toBeTruthy();
    rerender(<CodeInput aria-label="Config" language="json" value="{}" onChange={() => {}} validate={() => "command is missing"} />);
    expect(screen.getByText("command is missing")).toBeTruthy();
    expect(input("Config").getAttribute("aria-invalid")).toBe("true");
  });
});

describe("FileInput", () => {
  it("takes picked and dropped files, and refuses the wrong type", async () => {
    const got = vi.fn();
    const { container } = render(<FileInput label="Config" accept=".json" onFiles={got} />);
    const ok = new File(["{}"], "a.json", { type: "application/json" });
    await userEvent.upload(input("Config"), ok);
    expect(got).toHaveBeenLastCalledWith([ok]);
    got.mockClear();
    fireEvent.drop(container.querySelector(".dropzone")!, { dataTransfer: { files: [new File(["x"], "a.png")] } });
    expect(got).not.toHaveBeenCalled();
    expect(screen.getByText("a.png is not a .json file")).toBeTruthy();
  });
});

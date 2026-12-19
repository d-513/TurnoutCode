import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { Layout, type Crumb } from "../../components/Layout";
import { PageBranch } from "../../components/PageBranch";
import { setToken } from "../../api/client";
import { appStore, resetAppStore } from "../../store/app";
import { project } from "../../test/fixtures";

const options = ["main", "feat/x"].map((b) => ({ value: b, label: b }));
const crumbs: Crumb[] = [{ label: "api", href: "#/projects/p1" }, { label: "Code" }];

/** jsdom has no screen: say whether the shell is the phone's or the desk's (`desk:` in index.css). */
function phone(on: boolean) {
  const real = window.matchMedia;
  window.matchMedia = ((q: string) => ({ ...real(q), matches: q.includes("48rem") ? !on : false, addEventListener() {}, removeEventListener() {} })) as typeof window.matchMedia;
  return () => (window.matchMedia = real);
}

beforeEach(() => {
  setToken("t");
  resetAppStore();
  appStore.set((s) => ({ ...s, projects: [project()], nodes: [], graphs: {} }));
});

const page = (children: React.ReactNode, c = crumbs) => (
  <Layout route={{ name: "code", projectId: "p1" }} crumbs={c}>
    {children}
  </Layout>
);

describe("PageBranch: the one place for the branch a page is about", () => {
  let restore = () => {};
  beforeEach(() => (restore = phone(false)));
  afterEach(() => restore());

  it("sits in the top bar right after the project, and switches", async () => {
    const onChange = vi.fn();
    render(page(<PageBranch branch="main" options={options} onChange={onChange} />));
    const bar = within(screen.getByRole("navigation", { name: "Breadcrumb" }));
    const items = bar.getAllByRole("listitem").map((li) => li.textContent);
    expect(items[0]).toBe("api");
    expect(items[1]).toContain("main");
    expect(items[2]).toBe("Code");
    await userEvent.click(bar.getByRole("button", { name: "Branch: main" }));
    await userEvent.click(screen.getByRole("option", { name: "feat/x" }));
    expect(onChange).toHaveBeenCalledWith("feat/x");
  });

  it("is plain text, with the reason, when the page cannot change its branch", () => {
    render(page(<PageBranch branch="feat/x" options={options} onChange={() => {}} why="Reconciling this branch" />));
    const bar = within(screen.getByRole("navigation", { name: "Breadcrumb" }));
    expect(bar.queryByRole("button", { name: /^Branch/ })).toBeNull();
    expect(bar.getByText("feat/x").closest("span[title]")?.getAttribute("title")).toBe("Reconciling this branch");
  });

  it("leaves the slot empty on a page with no single branch", () => {
    render(page(<p>Artifacts</p>, [{ label: "api", href: "#/projects/p1" }, { label: "Artifacts" }]));
    const bar = within(screen.getByRole("navigation", { name: "Breadcrumb" }));
    expect(bar.getAllByRole("listitem")[1].childElementCount).toBe(0);
    expect(document.body.textContent).not.toContain("Branch");
  });

  it("is a row under the bar on a phone, not in the breadcrumb", () => {
    restore();
    restore = phone(true);
    render(page(<PageBranch branch="main" options={options} onChange={() => {}} />));
    const bar = within(screen.getByRole("navigation", { name: "Breadcrumb" }));
    expect(bar.queryByRole("button", { name: /^Branch/ })).toBeNull();
    const button = screen.getByRole("button", { name: "Branch: main" });
    expect(button.parentElement?.closest("header")).toBeTruthy();
    expect(button.parentElement?.className).toContain("desk:hidden");
  });
});

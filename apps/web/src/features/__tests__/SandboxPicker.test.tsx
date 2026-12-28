import { beforeEach, describe, expect, it, vi } from "vitest";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { SandboxBackend } from "../../bindings";
import { NodeSelector, type NodeTarget } from "../nodes/NodeSelector";
import { setToken } from "../../api/client";
import { resetAppStore } from "../../store/app";
import { callBody, mockFetch, node, project } from "../../test/fixtures";

beforeEach(() => {
  setToken("t");
  resetAppStore();
});

const incus: SandboxBackend = {
  id: "incus-1",
  name: "local-incus",
  kind: "incus",
  family: "connected",
  description: "VMs and containers",
  route: { kind: "direct" },
  host_node: null,
  status: "ok",
  reason: null,
  capabilities: { containers: true, vms: true },
  settings: { default_vm: true },
  secrets_set: [],
  sandbox_count: 2,
  created_at: 1,
};

const podman: SandboxBackend = {
  id: "pc/oci",
  name: "Docker / Podman on sz-pc",
  kind: "oci",
  family: "built_in",
  description: "OCI containers and KVM microVMs",
  route: null,
  host_node: "pc",
  status: "ok",
  reason: null,
  capabilities: { containers: true, vms: false },
  settings: {},
  secrets_set: [],
  sandbox_count: 0,
  created_at: 0,
};

describe("NodeSelector", () => {
  it("separates standalone nodes and sandboxes, selects a provider directly, and nests only this project's VMs inside the provider dropdown", async () => {
    const p1 = project({ id: "p1", name: "TurnoutCode" });
    const pc = node({ id: "pc", name: "sz-pc" });
    const p1Vm1 = node({ id: "vm-p1-1", name: "turnoutcode", isolation_tier: "sandboxed", sandbox_backend: "incus-1", project_id: "p1" });
    const p1Vm2 = node({ id: "vm-p1-2", name: "turnoutcode-2", isolation_tier: "sandboxed", sandbox_backend: "incus-1", project_id: "p1" });
    const otherProjVm = node({ id: "vm-p2-1", name: "other-app", isolation_tier: "sandboxed", sandbox_backend: "incus-1", project_id: "p2" });

    const onChange = vi.fn<(t: NodeTarget) => void>();
    render(
      <NodeSelector
        project={p1}
        nodes={[pc, p1Vm1, p1Vm2, otherProjVm]}
        backends={[incus, podman]}
        value={{ kind: "node", nodeId: "pc" }}
        onChange={onChange}
        localNodeId="pc"
        allowAny
      />,
    );

    await userEvent.click(screen.getByRole("button", { name: "Node: sz-pc" }));
    const list = within(screen.getByRole("listbox", { name: "Node" }));

    // Two distinct sections: Standalone nodes and Sandboxes.
    expect(list.getByText("Standalone nodes")).toBeTruthy();
    expect(list.getByText("Sandboxes")).toBeTruthy();
    expect(list.getByText("sz-pc")).toBeTruthy();
    expect(list.getByText("local-incus")).toBeTruthy();
    expect(list.getByText("Docker / Podman on sz-pc")).toBeTruthy();

    // Clicking the sandbox provider directly selects the provider (auto-resolves project VM).
    await userEvent.click(list.getByRole("option", { name: /local-incus/ }));
    expect(onChange).toHaveBeenCalledWith({ kind: "provider", backendId: "incus-1" });

    // Reopen and expand the inconspicuous nested dropdown on local-incus.
    await userEvent.click(screen.getByRole("button", { name: "Node: sz-pc" }));
    await userEvent.click(screen.getByRole("button", { name: "Choose sandbox VM on local-incus for TurnoutCode" }));
    const nested = within(screen.getByTestId("nested-vms-incus-1"));

    // Only TurnoutCode's VMs appear — never other-app's VM!
    expect(nested.getByRole("option", { name: "turnoutcode (Online)" })).toBeTruthy();
    expect(nested.getByRole("option", { name: "turnoutcode-2 (Online)" })).toBeTruthy();
    expect(nested.queryByText("other-app")).toBeNull();

    // Picking the 2nd VM selects that specific VM node.
    await userEvent.click(nested.getByRole("option", { name: "turnoutcode-2 (Online)" }));
    expect(onChange).toHaveBeenCalledWith({ kind: "node", nodeId: "vm-p1-2" });
  });

  it("creates a second project sandbox directly from the nested provider dropdown", async () => {
    const p1 = project({ id: "p1", name: "TurnoutCode" });
    const pc = node({ id: "pc", name: "sz-pc" });
    const p1Vm1 = node({ id: "vm-p1-1", name: "turnoutcode", isolation_tier: "sandboxed", sandbox_backend: "incus-1", project_id: "p1" });
    const created = node({
      id: "vm-p1-2",
      name: "turnoutcode-2",
      isolation_tier: "sandboxed",
      sandbox_backend: "incus-1",
      project_id: "p1",
      status: "provisioning",
    });
    const fetch = mockFetch({
      "POST /sandbox-backends/incus-1/provision": () => created,
    });
    const onChange = vi.fn<(t: NodeTarget) => void>();

    render(
      <NodeSelector
        project={p1}
        nodes={[pc, p1Vm1]}
        backends={[incus]}
        value={{ kind: "provider", backendId: "incus-1" }}
        onChange={onChange}
      />,
    );

    await userEvent.click(screen.getByRole("button", { name: "Node: local-incus (turnoutcode)" }));
    await userEvent.click(screen.getByRole("button", { name: "Choose sandbox VM on local-incus for TurnoutCode" }));
    await userEvent.click(within(screen.getByTestId("nested-vms-incus-1")).getByRole("button", { name: /New VM for TurnoutCode/ }));

    await waitFor(() =>
      expect(callBody(fetch, "POST /sandbox-backends/incus-1/provision")).toEqual({
        name: null,
        project_id: "p1",
        template: null,
        vm: null,
      }),
    );
    expect(onChange).toHaveBeenCalledWith({ kind: "node", nodeId: "vm-p1-2" });
  });

  it("supports OCI microVMs when host advertises VM capability and respects default_vm", async () => {
    const p1 = project({ id: "p1", name: "TurnoutCode" });
    const pc = node({ id: "pc", name: "sz-pc" });
    const ociMicroVm: SandboxBackend = {
      ...podman,
      id: "pc/oci-krun",
      name: "Podman (krun) on sz-pc",
      capabilities: { containers: true, vms: true },
      settings: { default_vm: true, runtime: "krun" },
    };
    const ociDefaultContainer: SandboxBackend = {
      ...podman,
      id: "pc/oci-both",
      name: "Podman (mixed) on sz-pc",
      capabilities: { containers: true, vms: true },
      settings: { default_vm: false },
    };

    render(
      <NodeSelector
        project={p1}
        nodes={[pc]}
        backends={[ociMicroVm, ociDefaultContainer]}
        value={{ kind: "node", nodeId: "pc" }}
        onChange={() => {}}
        localNodeId="pc"
      />,
    );

    await userEvent.click(screen.getByRole("button", { name: "Node: sz-pc" }));
    const list = within(screen.getByRole("listbox", { name: "Node" }));
    expect(list.getByText("Auto-creates VM for TurnoutCode")).toBeTruthy();
    expect(list.getByText("Auto-creates container for TurnoutCode")).toBeTruthy();
  });

  it("hides unconfigured (misconfigured) sandbox providers and omits the Sandboxes section when none are configured", async () => {
    const p1 = project({ id: "p1", name: "TurnoutCode" });
    const pc = node({ id: "pc", name: "sz-pc" });
    const unconfiguredOci: SandboxBackend = {
      id: "pc/oci-missing",
      name: "Docker / Podman (unconfigured) on sz-pc",
      kind: "oci",
      family: "built_in",
      description: "",
      route: null,
      host_node: "pc",
      status: "misconfigured",
      reason: "Podman/Docker is not installed",
      capabilities: { containers: false, vms: false },
      settings: {},
      secrets_set: [],
      sandbox_count: 0,
      created_at: 0,
    };
    const unconfiguredTart: SandboxBackend = {
      ...unconfiguredOci,
      id: "pc/tart",
      name: "macOS VMs (Tart) on sz-pc",
      kind: "tart",
      reason: "Tart is not installed",
    };

    const { rerender } = render(
      <NodeSelector
        project={p1}
        nodes={[pc]}
        backends={[unconfiguredOci, unconfiguredTart]}
        value={{ kind: "node", nodeId: "pc" }}
        onChange={() => {}}
        localNodeId="pc"
      />,
    );

    await userEvent.click(screen.getByRole("button", { name: "Node: sz-pc" }));
    const list = within(screen.getByRole("listbox", { name: "Node" }));
    expect(list.getByText("Standalone nodes")).toBeTruthy();
    expect(list.queryByText("Sandboxes")).toBeNull();
    expect(list.queryByText(/unconfigured/)).toBeNull();
    expect(list.queryByText(/Tart/)).toBeNull();

    // When one provider IS configured, only that provider appears; unconfigured ones stay hidden.
    rerender(
      <NodeSelector
        project={p1}
        nodes={[pc]}
        backends={[unconfiguredOci, podman, unconfiguredTart]}
        value={{ kind: "node", nodeId: "pc" }}
        onChange={() => {}}
        localNodeId="pc"
      />,
    );
    const updated = within(screen.getByRole("listbox", { name: "Node" }));
    expect(updated.getByText("Sandboxes")).toBeTruthy();
    expect(updated.getByText("Docker / Podman on sz-pc")).toBeTruthy();
    expect(updated.queryByText(/unconfigured/)).toBeNull();
    expect(updated.queryByText(/Tart/)).toBeNull();
  });
});

# Product

<!-- impeccable:product-schema 1 -->

## Platform

web

One React app, served by the Hub: in the browser, as an installable PWA on the phone, and inside the Tauri desktop window (Linux, macOS).

## Users

First the author, who is the only user today. Later, developers like them: people who self-host and run several coding agents (Claude Code, Codex, Gemini, Antigravity, local models) on their own computers and sandboxes.

They know Git, terminals and servers, and need no introduction to those. Newcomers to self-hosting or coding agents are not who this is designed for.

## Product Purpose

Turnout Code is a single-user, self-hosted control plane for coding agents. It keeps the state of the work (chats, uncommitted changes, branches, pull requests) apart from the computer that runs it.

Four jobs matter equally; none may be traded away for another:

1. **Supervise parallel chats.** See across many branches what is working, what is done and what needs the user.
2. **Work closely in one chat.** Prompt, read the agent's output, check changes, use the terminal.
3. **Check in from the phone.** Answer approvals, send a follow-up or start a chat away from the desk.
4. **Move and reconcile work.** Change node, agent or branch; merge, resolve conflicts, push.

Success: the user can stop in one place and carry on in another, with nothing lost and nothing to copy by hand.

## Positioning

Work is not tied to a machine. Chats, uncommitted changes and branches live in the user's own Hub, so the computer, sandbox, agent or device can change in the middle of the work.

The branch timeline and running on one's own infrastructure support this; they are not the lead claim.

## Operating Context

- Work belongs to a project (a Git repository) and a branch. Every branch has its own folder on the node that works on it.
- Chats run for minutes to hours while the user does something else. Several run at once.
- Used next to an editor, a terminal, GitHub and the agents' own command line tools, whose settings and logins Turnout can read or carry over.
- Nodes are the user's computers and servers, plus sandboxes (Incus containers and VMs, Proxmox, Firecracker). They come and go, so offline is an ordinary state.
- Teamwork happens through GitHub pull requests, not inside Turnout.

## Capabilities and Constraints

- A branch is on one node at a time. Several chats may share it there; chats elsewhere wait or are moved.
- Uncommitted work is synced to the Hub and is always shown as such.
- Nothing reaches `origin` unless the user pushes. Conflicts change nothing until they are resolved; an agent can resolve them.
- Chats on a computer run in Auto access by default, and Full access is a deliberate choice there; in sandboxes Full access is the default.
- Secrets are never shown: logins by name only, values masked, contents of env files never returned.
- The Hub, node daemon, desktop app and web UI are always built and restarted together. The product is unreleased and nothing has to stay backward compatible.
- Current terms in the UI: chat, session, branch, node. The code's own words ("block") stay out of it.
- Out of scope for V1: several users and roles, an extension system, push notifications.

Details: `docs/V1_Blueprint.md` (product behaviour), `AGENTS.md` (implementation).

## Brand Commitments

- The name: Turnout Code, "Turnout" for short.
- The logo: a railway switch, one track and the one that leaves it. Source `brand/mark.svg`, rules in `brand/README.md`: ink on paper or the reverse, no gradients, no other colours.

Nothing else is fixed. The present colours, typeface, components, wording and railway imagery describe today's UI and may be replaced by a deliberate redesign; smaller changes keep to them.

## Evidence on Hand

- The working product, run locally with `make dev` or `make app`.
- The logo and app icons in `brand/`.
- No testimonials, outside users, benchmarks, pricing, press or product screenshots exist. Do not invent any.
- Not yet tested, so not to be claimed as proven: Firecracker, Proxmox, real GitHub remotes, and recent UI on macOS (`AGENTS.md` §9).

## Product Principles

1. **The work outlives the machine.** Changing node, agent or device must feel ordinary, and it is always clear where work is and whether it is safe.
2. **What needs the user comes first.** Something waiting for an answer is never harder to find than something that is running.
3. **Overview and depth are equals.** Neither the view across branches nor the single chat is the side screen of the other.
4. **The phone does the real job.** Approvals, follow-ups and starting a chat work there in full.
5. **Never lose or publish work silently.** Say plainly what will happen to changes, and why something is refused.

## Accessibility & Inclusion

Sensible basics, without a formal standard: good contrast and use by keyboard.

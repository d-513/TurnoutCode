# Git that works the way agents (and you) expect

Plan, 15 December 2026, rewritten after your answers to the version of 14 December. Built since (15 December 2026): Git hosts (GitHub, GitLab, Gitea/Forgejo; `origin` is the real upstream), fetch before a chat, new commits on the lane
with rebase or merge, restack, squash detection, renames, tags, undo points and Go back, push with lease, rewritten history on origin, rewind with files.
See AGENTS.md §5. Not built: anything else below. "Tested" means I ran
the command in a copy of the folder layout Turnout makes; the rest is read from the code.

## Short version
Agents use plain `git` from habit, so plain `git` has to work. The biggest gap is being closed in this round: **`origin` is the real upstream**
in every folder Turnout makes, on GitHub, GitLab (also self-hosted) and Gitea/Forgejo. No door in the Hub, no push rules of our own.

- **Whoever has a login can push.** On your computer that is you. In a sandbox it is whatever you hand it through [Credentials.md](Credentials.md),
  or nothing, and then you push from your own computer or with Turnout's Push button, which uses the Hub's account for that host.
- **Protection lives at the forge.** Protected branches and required reviews are the real defence, because only the forge sees every push.
- **What is left for Turnout**: history rewritten on either side, undo points, working with others, the forge features beyond GitHub
  (merge requests, pipelines), and a few small repairs.

## Decided (15 December 2026)
- `origin` is the upstream's real address. No proxy: it would only repeat what the forge already does, and do it worse.
- No push rules in Turnout. Agents are told to push the branches they made, never the default branch, never over others' commits; the forge
  enforces what matters.
- **Agents push their own branches** without asking. A pull request still needs you.
- **New commits from others**: rebase for branches only Turnout has touched, merge otherwise. Remembered per project, never in the middle of a turn.

## What fails today
| Someone wants to | Today | After this round | Seen |
|---|---|---|---|
| `git push origin feat`, `git fetch origin` in a sandbox | `'origin' does not appear to be a git repository` | Real origin. Without a login git says so plainly, as it would anywhere | tested |
| The same on a computer | Goes to the Hub, reports success, GitHub unchanged | Real origin, with your login | code |
| `git push --force-with-lease` after a rebase | Hub yes, origin no way | Works from the folder with a login. Turnout's Push button still never forces | code |
| `gh pr create`, `glab mr create` | `gh` can't tell the repository; no login in sandboxes | The remote names the repository. The login is a credential | code |
| A push the agent made itself | – | The Hub sees it at its next fetch (≤ 30 s while a project is open, otherwise the poll) | code |
| `git switch main`, `git checkout -B main`, `git branch -f main` | `'main' is already used by worktree`. Right: `switch_branch` and `open_branch` exist for this | – | tested |
| `git stash` | Shared by all branches of a repo on that computer: another chat's `stash pop` can take yours. Never reaches the Hub | – | tested |
| `git branch -m new` | The folder is on `new`, Turnout still says `old`, and nothing is synced under either name | – | tested + code |
| `git tag v1` | Stays on that computer, or reaches only the Hub | Can be pushed to origin; Turnout doesn't show tags | tested |
| Colleague squash-merges your PR | Merged for GitHub PRs. Elsewhere the branch looks unmerged forever | – | code |
| Colleague force-pushes the branch | Shown as ahead *and* behind; "Pull" merges their old and new history together | – | code |
| Git LFS | Objects never reach the Hub | Download and upload work against origin with a login. Objects of commits not yet pushed don't move with a branch to another node | code |
| Submodules | Changes of the pointer are ignored in the sync | Cloning works against the real addresses, with a login | code |
| Commit hooks, signing | Agents' own commits follow your config on computers. In sandboxes: name and e-mail only, never signed | – | code |
| A merge, rebase or cherry-pick stopped half-way | Lost when the chat moved | **Fixed.** Merge, cherry-pick and revert travel with the branch; rebase, am and bisect stay in their folder and keep it from moving | – |

## Design
### 1. `origin` is origin (being built)
Every folder Turnout makes has two remotes: `turnout` (internal, as today) and `origin`, the project's real address. A repo you cloned yourself
keeps its own. What Turnout adds on top:
- **Upstreams.** A branch that exists on origin tracks `origin/<branch>`, so `git status`, `git pull --rebase` and `git push` mean what people
  think they mean. A new branch gets its upstream on its first push (`push.autoSetupRemote`).
- **Instructions.** The tool server's text says: push your own branches; open a pull or merge request with the forge's tool; never push the
  default branch; never force over commits that aren't yours. Agents follow this well; the forge stops the rest.
- **The Hub hears about pushes.** A push moves `refs/remotes/origin/<branch>` in the folder, and the node already watches the git dir's `logs/`.
  It tells the Hub, which fetches at once instead of at the next poll.
- **Turnout's Push button** pushes from the Hub with the Hub's account for that host (being built).

| Who pushes | With what |
|---|---|
| An agent on your computer | Your own login, like you |
| An agent in a sandbox | The credential you gave it, with the policy you chose ([Credentials.md](Credentials.md)). Without one it can't push, and says so |
| The Push button | The Hub's account for that host |

Fetching a private repository needs a login too. A sandbox without one still gets every branch from the Hub through `turnout`, as today.

### 2. Rewritten history is its own state
When origin's branch no longer contains what we last saw there, don't count ahead and behind. Say **"History was rewritten on origin"** and offer:
- **Take theirs, put my commits on top** (default). Only commits that were never on origin are replayed.
- **Take theirs.** Mine goes to `<branch>-before-<date>` first.
- **Keep mine**, a push with lease, so it fails if origin moved again meanwhile.

`git range-diff` gives the summary. Conflicts go to an agent exactly like merge conflicts.

The other direction: when the branch was rewritten in Turnout (rebase, amend, rewind) and origin still has exactly what we last saw, the Push
button pushes **with lease** and says how many commits it replaced. Anything else goes through the choice above.

### 3. Nothing is lost: an undo for Git
Every time a branch moves other than forward (force, reset, rebase, delete, rewind, and a fetch that finds origin rewritten), the Hub keeps the old
tip under `refs/turnout/undo/<branch>/<time>` for 30 days. The branch menu gets **"Go back to…"** with those points and the snapshot of uncommitted
work from that moment.
This also makes "revert the files too" possible when you go back to an earlier message: each prompt would remember tip + snapshot. Several chats
can share a branch, so going back would also undo the others' work; with undo points that can be said honestly: "also undoes 2 changes by *Fix login*".

### 4. Working with others
- **Before work starts** on a branch that exists on origin: fetch, and fast-forward if it is clean. Already so on project open; it should also happen
  when a chat starts.
- **While work goes on**: "3 new commits by Anna" on the lane. *Bring in* rebases a branch only Turnout has touched and merges any other (decided).
  Never in the middle of a turn.
- **Someone else's pull request**: fetch its head (`refs/pull/<n>/head`, on GitLab `refs/merge-requests/<iid>/head`). Push goes to their fork
  only if they allow edits; otherwise a new branch and request.
- **Stacked branches** (B on A, A merged by squash): offer to move B with `git rebase --onto main <old A>`. Turnout knows the old A, so this is one
  click, while agents regularly get it wrong.

### 5. Forges beyond GitHub
Being built: GitLab (also self-hosted) and Gitea/Forgejo as hosts, with an account per host for the Hub's fetches and pushes. Everything that is
GitHub-only today (state of the pull request and CI on the timeline, *Open PR*, *Address reviews*, *Fix CI*) needs one small adapter per kind:

| | GitHub | GitLab | Gitea / Forgejo |
|---|---|---|---|
| Request | Pull request | Merge request (`iid`) | Pull request |
| Its head | `refs/pull/<n>/head` | `refs/merge-requests/<iid>/head` | `refs/pull/<n>/head` |
| Checks | Checks and Actions | Pipelines and jobs | Actions (Forgejo, Gitea) or an outside CI through commit statuses |
| Review comments | Reviews | Discussions | Reviews |
| Agents' tool | `gh` | `glab` | `tea` |
| Host for the tool | `GH_HOST` | `GITLAB_HOST` | its config file |

What self-hosted adds:
- **Its own address for the API**, and often its own certificate authority. The Hub needs to trust it, and so does the tool in a sandbox.
- **Polling.** A Hub at home can't receive the forge's webhooks, so it asks, with ETags where the host supports them.
- **Older versions.** Ask the host for its version once and leave out what it can't do, instead of failing.

The forge layer is a trait with the few calls Turnout needs (find the request of a branch, its state, its checks, open one, comment), like
`github::GithubApi` today, with one implementation per kind.

### 6. Small repairs
- **Rename**: when a folder's branch was renamed and the old name is gone, rename it in Turnout: lanes, chats, request.
- **Tags**: send new tags to the Hub with the commits; list them on the timeline.
- **Stash**: say in the agents' instructions to commit instead; show leftover stashes of a folder before it is deleted.
- **Squash merges**: a branch also counts as merged when its whole diff is already in the base (compare `git patch-id` of the combined diff). This
  works on every host, with or without a request.
- **LFS**: carry LFS objects of unpushed commits with the branch, like blobs. Until then say "this repo uses LFS" when adding it.
- **Submodules**: show a changed pointer as a change.

## Order
| # | Step | Size |
|---|---|---|
| 1 | Upstreams, instructions, the node tells the Hub about a push | 1 day |
| 2 | Rewritten history; Push button with lease | 2–3 days |
| 3 | Undo points and "Go back to…" | 2 days |
| 4 | Working with others: fetch before a chat, new commits on the lane, rebase or merge, stacked branches | 2–3 days |
| 5 | Forge adapters: requests, checks and their actions for GitLab and Gitea/Forgejo | 4–5 days |
| 6 | Rename, tags, squash detection, stash | 2 days |
| 7 | LFS objects between nodes, submodule pointers | later |

1 is small and makes this round's change complete. 2 and 3 belong together: force pushes are only harmless with a way back.

## Rejected
- **A door for `origin` in the Hub** (the plan of 14 December): a proxy for something the forge already does, with rules that the forge's own
  protection makes redundant.
- **Push rules in Turnout**: an agent with a login can push past them anyway. Protected branches can't be talked around.
- **Wrapping or replacing `git` on the PATH**: breaks with absolute paths, libgit2, IDEs, and surprises you in the terminal.
- **Git tools (`push`, `rebase`, …) for agents**: they know `git` far better than any tool we'd describe. Tools stay for what Git can't say:
  which folder, which computer.

## For you to decide
1. Should the Push button push with lease by itself when only Turnout rewrote the branch, or always ask? I'd say by itself, with the number of
   replaced commits in its message, once undo points exist.
2. Which forge gets requests and checks first after GitHub? I'd say GitLab: it is the one people self-host for work.

# Credentials: logins that agents can ask for

Plan, 15 December 2026, rewritten after your answers to the "Connections" plan of 14 December. Built 15 December 2026: steps 1–5 (store and Settings → Credentials, presets with Use my login and checks, delivery at start and on request with a
card, the Git credential helper in sandboxes, where-is-it, Remove everywhere, masking); agents' logins live here too. Step 6, the placeholder proxy,
is still a plan. Known gaps: offline nodes learn of a removal only when the chat leaves; a value split across two live chunks is only masked once finished. Continues
[Environments.md](Environments.md), which already decided: no dotfiles in sandboxes.

## Short version
A **credential** is a name, some variables and/or files, and a **policy**: *ask* or *auto-approve*, and where it may go. Agents ask for one by name
through a Turnout tool and say why; you allow it, or it is allowed by itself. Auto-approved ones are there from the start.

Getting started must be quick, so **presets know where tools keep their login on your computer**. "Use my gh login" is one click: Turnout reads it
from a node, the same way Settings → Agents imports agent config today. If you want it safer, you make a limited token and set *ask*. Both are
fine; it is your choice per credential, and the engine doesn't care which.

Whether sandboxes may deploy, or only to previews, and whether Colab runs only from your computer, is then not a rule in Turnout but which
credentials you make and how you set them:

```text
GitHub · my gh login        gh         ask   · computers, sandboxes · all projects
Cloudflare preview          wrangler   auto  · sandboxes            · shop
Cloudflare production       wrangler   ask   · computers            · shop
Colab                       colab      ask   · computers            · all projects
```

## Why it is messy today
- Variables belong to **an agent**, not to a tool or project. `CLOUDFLARE_API_TOKEN` has to be entered for Claude, Codex and Gemini separately.
- Every chat of that agent gets all of them, in every project, from the start.
- Login files are copied from a fixed list that knows agents, not `gh` or `wrangler`.
- In sandboxes `XDG_CONFIG_HOME` points at the agent's private folder. `gh auth login` in the terminal therefore works for that chat, then is gone.

## A credential
| Part | Example | Note |
|---|---|---|
| Name | *GitHub · my gh login* | What you and agents see. Never the value |
| Tool | gh | From a preset, or *custom*. Gives the check command and the hint for agents |
| Variables | `GH_TOKEN`, `GH_HOST` | Any number |
| Files | `hosts.yml` → where gh looks | Content, and where it goes: a place the tool reads, or a path a variable points to |
| Policy | *ask* or *auto* | *auto* = handed out without asking, and present from the start |
| Where | computers, sandboxes, or both | Per credential. Two entries if you want different policies per place |
| Projects | all, or chosen ones | Sandboxes only ever get those of their chats' projects |
| Check | `gh auth status` | Run on a node when you save, and on request |

Stored encrypted in the Hub, like agent logins (`TURNOUT_SECRET_KEY`). Editing is one page: name, the variables as a key/value list, the files
with their target and an editor, two switches. Values are never shown again after saving, only replaced.

## Quick start: presets
A preset is a small entry in a table in the code: where the login lives on a computer, how to read it, what to hand out, the check, and a warning
if there is one. *Use my login* asks a node of yours (normally the one you sit at) for it, like *Import from this computer* in Settings → Agents
(`HubRequest::ReadAgentConfig`): the node only reads paths and runs commands the preset names, shows the entry masked first, and sends it once you
confirm.

| Tool | Read from your computer | Handed out as | Careful |
|---|---|---|---|
| **gh** | `gh auth token` (works also when gh keeps it in the keyring) | `GH_TOKEN` (+ `GH_HOST` for GitHub Enterprise) | Your login can do everything you can. A fine-grained token is the safer preset |
| **glab** | `~/.config/glab-cli/config.yml` | `GITLAB_TOKEN`, `GITLAB_HOST` | Same |
| **tea** (Gitea, Forgejo) | `~/.config/tea/config.yml` | the file | Same |
| **Cloudflare** (`wrangler`) | Your login file under `~/.config/.wrangler/` | the file | It renews itself, and two copies may log each other out. The preset suggests an API token instead: `CLOUDFLARE_API_TOKEN`, `CLOUDFLARE_ACCOUNT_ID` |
| **Google Cloud, Colab** | `~/.config/gcloud/application_default_credentials.json` (made by `gcloud auth application-default login`) | the file, `GOOGLE_APPLICATION_CREDENTIALS`; Colab with `colab --auth=adc` | Colab's normal login is in the keyring, so ADC is the way. It reaches your whole Google account |
| **Hugging Face** (`hf`) | `~/.cache/huggingface/token` | `HF_TOKEN` | – |
| **npm** | the `_authToken` line of `~/.npmrc` | `NPM_TOKEN` and an `.npmrc` that uses it | Read-only tokens unless you publish |
| **Docker** | `~/.docker/config.json` | the file, `DOCKER_CONFIG` | Often there is only a pointer to the keyring; the preset then says "nothing to copy" |
| **AWS** | a profile in `~/.aws/credentials` and `config` | the files, `AWS_PROFILE` | SSO sessions expire within hours |
| **SSH key for Git** | a key file you name | the file, `GIT_SSH_COMMAND` | Use a deploy key of one repository, not your own key |
| **Custom** | any file under your home, any value you type | what you say | – |

A login that renews itself gets *Read again from …* and shows when it was read. Ten presets cover nearly everything; a new one is a few lines.

## How agents get them
**From the start**: credentials with *auto* that are allowed for this place and project are delivered before the agent starts.

**On request**, through two tools on Turnout's tool server:
- `credentials()`: every credential this chat could get, with its tool, whether it is already here, *ask*, or not allowed here. Names only.
- `request_credential(name, reason)`: *auto* → delivered, and the answer says how to use it. *ask* → a card in the chat: "*Fix deploy* wants
  **Cloudflare production**: *deploy the fixed worker*", with *Allow for this chat* and *Deny*. The tool waits up to a few minutes, then answers
  "not answered yet, go on or end your turn"; your later answer delivers it and tells the agent with the next message. In a Build step the agent
  isn't held at all ([Modes.md](Modes.md)).

The tool server's instructions say: if a command needs a login, look at `credentials` before logging in yourself or asking for a token in the chat.

### Delivery, honestly
A process's environment is fixed when it starts. The agent, and every shell it has open, can't see a variable that was added later. Files don't
have that problem: a tool reads its login file each time it runs. So each chat gets a private folder (`$TURNOUT_CREDENTIALS`, in memory, `0700`,
deleted when the chat leaves the node), and a credential arrives in it in three forms at once:

| Form | Takes effect | For |
|---|---|---|
| **Files** where the tool looks | At its next run | In sandboxes the tools' path variables (`GH_CONFIG_DIR`, `DOCKER_CONFIG`, `CLOUDSDK_CONFIG`, …) point into that folder from the start, so a file written later is found at once. `XDG_CONFIG_HOME` already points at a private folder there |
| **`$TURNOUT_CREDENTIALS/env`**, an `export` per variable | For Claude Code: at its next command. Claude reads the file named in `CLAUDE_ENV_FILE` before each command (found in the installed version; to confirm in a test). Everyone else: when sourced | The answer of `request_credential` says "start the command with `. \"$TURNOUT_CREDENTIALS/env\" &&`". New terminals read it; open ones need the same line |
| **The next agent process** | From the next turn | Only agents that support `session/resume` get Turnout's tools at all, so each of them can be restarted between turns and resumed, as `switch_branch` already does, now with the variables in its environment |

| Agent | Files | Variables |
|---|---|---|
| Claude Code | at once | next command |
| Codex | at once | when sourced; from the next turn by itself. Codex may filter variables named like `*TOKEN*` or `*KEY*` out of its commands (`shell_environment_policy`): check against the installed version |
| Gemini, Antigravity, opencode | at once | when sourced; from the next turn by itself |
| Terminals | at once | new ones at once, open ones when sourced |

**Git** needs none of this. In sandboxes Turnout sets a credential helper in the folder's Git config that reads the chat's folder, and Git asks the
helper at every push and fetch. So a granted GitHub, GitLab or Gitea credential, or an SSH key, works for the very next `git push origin`. This is
where pushes from sandboxes get their login ([Git.md](Git.md)).

**On your computer** agents run as you, so your own logins already work and Turnout adds nothing it isn't asked for. It never writes into your home
folder there: a granted credential goes into the chat's folder, as variables and as files with their path variables in the env file.

## Rules
1. **Nothing without a policy.** A credential reaches a chat only if it is allowed there (place and project), and only by *auto* or your answer.
2. **Sandboxes only get credentials of their chats' projects.** The Hub checks that already for agent logins (`FetchHarnessProfile`); same check.
3. **Gone with the chat.** The folder is deleted when the chat leaves the node. A moved chat gets what it was given again where it arrives, if
   that place is allowed. Changing a credential rewrites it everywhere it is.
4. **Code from others gets none.** A chat on somebody else's pull request gets no credentials unless you switch on "also for code from others"
   on that credential.
5. **Never in** `.turnout.toml`, prepared sandboxes, artifacts, snapshots or logs. The folder is outside the branch's folder, so it is never synced.
6. **Masked.** Output that contains a known value is masked before it leaves the node, in the chat, in live text and in tool output.
7. **You can see it.** Each credential lists where it is now, when it was handed out, to which chat, and the reason it gave. *Remove everywhere* is
   one click: files are deleted at once, the env file is rewritten; a process that already read a variable keeps it until it ends. A link to
   revoke it at the provider sits next to the button.

The honest limit: **an agent can read what it was given**, and a tricked one can send it anywhere. That is why *ask*, limited tokens, and
*Remove everywhere* matter, and why your own full login is better kept to computers or to *ask*.

## Later: tokens that never enter the sandbox
Docker, Cloudflare and LangSmith do this for their sandboxes: the sandbox holds a placeholder, and a proxy outside puts the real token into the
request. Turnout could do it too, because sandbox traffic to a node is ours. Costs: the proxy has to open encrypted traffic (own certificate in the
sandbox), some tools refuse that, and it needs a list of which token goes to which address. It also gives you a list of allowed addresses, which
is worth more than hiding the token. In the engine it is just another way to deliver a credential, chosen per credential, so nothing else changes.
Do it after the simple version has shown which tools matter.

## Order
| # | Step | Size |
|---|---|---|
| 1 | Store and Settings → Credentials: variables, files, policy, where, projects, custom; *auto* ones delivered at start | 2–3 days |
| 2 | Presets with *Use my login* from a node; checks | 2 days |
| 3 | `credentials` and `request_credential`, the card, delivery during a chat (folder, env file, `CLAUDE_ENV_FILE`, restart with resume) | 2–3 days |
| 4 | Git credential helper in sandboxes | 1 day |
| 5 | Where-is-it list, *Remove everywhere*, masking | 1–2 days |
| 6 | Proxy with placeholders | 5+ days, later |

The variables in Settings → Agents that are really tools' logins move here. What belongs to the agent itself (its own login and options) stays there.

## For you to decide
1. What should *Use my login* start with: *ask* everywhere, or *auto* on computers? I'd say *ask* everywhere: it is your full login, and one click
   makes it *auto* if you want.
2. Should the agents' own logins move into the engine too, as credentials that are always *auto* for one agent? I'd say later: same store, but not
   now, because they are needed before the agent can ask for anything.

## Sources
Checked 14 and 15 December 2026 (search results, the tools installed here, claude-agent-acp 0.117.1 and its Claude binary; I did not log in to anything).
[gh fine-grained tokens](https://docs.github.com/en/authentication/keeping-your-account-and-data-secure/managing-your-personal-access-tokens) ·
[wrangler variables](https://developers.cloudflare.com/workers/wrangler/system-environment-variables) ·
[wrangler profiles](https://developers.cloudflare.com/workers/wrangler/profiles/) ·
[Colab CLI](https://github.com/googlecolab/google-colab-cli) ·
[Docker sandbox credentials](https://docs.docker.com/ai/sandboxes/security/credentials/) ·
[Cloudflare sandbox auth](https://blog.cloudflare.com/sandbox-auth/) ·
[LangSmith auth proxy](https://langchain.com/blog/how-auth-proxy-secures-network-access-for-langsmith-agent-sandboxes)

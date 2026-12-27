# Rules for agents

## Track every change in Overbuilt

Before starting work, find or create the task in the Spook project and claim it.
Track each change separately, including fixes, tests, tooling, releases and follow-up work.
Give **each changed button or other control its own subtask**, even for a small change
to its appearance, wording, position, keyboard behavior or enabled state. Group related
subtasks under the feature. Reuse an existing record for the same change.

Use a top-level task for each deliverable with a clear finish line. Create its
subtasks before implementation. Move the parent and the work underway to
`in_progress`. Mark each finished item `done` as soon as its checks pass.
Mark blocked work `waiting` and record what will unblock it.

Before reporting progress, compare the diff and CI results with Overbuilt.
Fill gaps, close verified subtasks, and check the parent's status and counts.
Complete the parent when its scope is met. Label historical backfills and
distinguish them from work performed today.

Record what changed, link the commit or pull request, and say what was verified and
what remains untested. Update the record as checks, blockers and installation status
change. Complete finished tasks and release claims when stopping. Keep sensitive
diagnostics private. Pass these rules to every agent working on Spook.

## Resource limits

The internet connection of the laptop has a daily limit. Sending the source tree to sandboxes used 13.5 GB in one day, so
these rules apply to every session and every subagent. Pass them on to each subagent you start.

1. **Never send the whole repository from the laptop.** No `boat push`, `boat run --push`, `instabox push`,
   `instabox run --push`, `scp`, `rsync` or tar of the tree.
2. **Sync through GitHub.** Each sandbox has one clone that stays there with its `target` directory. Commit to a work
   branch, push it, then fetch and check it out on the sandbox. Never push unfinished work to `main`.
3. **Send uncommitted changes only as a compressed diff**, new files included.
   `tools/sync.sh MACHINE DIR` does 2 and 3: run it in your worktree. It refuses diffs of more than 1 MB. Findings about
   open security problems must not reach GitHub: put `PRIVATE=1` before it.
4. **Reuse sandboxes and their build caches.** No new sandbox and no new clone for each task.
5. **Batch edits**, then sync once before a build or test run, not after every edit.
6. **Build and test on the sandbox**, not on the laptop: browser tests, Web Platform Tests and page loads too. Logs,
   screenshots and binaries stay there. Bring back short summaries, or the one file you need.
7. **Do not poll sandboxes in tight loops.** Use one command that waits until the job is done.
8. **At most 3 agents run at once.** Keep the output of tools short.
9. **Watch the InstaBox budget:** $5 a month, and the boxes stop when it runs out. Use 4 vCPU and 8 GB unless a job needs
   more, pause boxes that nobody uses, and push work to GitHub often.

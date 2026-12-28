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

## Delivery and resource limits

1. Use `lanes new` for worktrees. Only run `lanes clean` when asked.
2. Push finished changes directly to `main` with a normal fast-forward push.
   Check the remote first. Never force-push or publish open security findings.
3. Prefer Boat for routine Linux builds, tests, page loads and benchmarks.
   Check included time first, coordinate sandbox use, set a bounded lifetime
   and stop idle machines. No overages, billing changes, InstaBox or local runs.
   Batch checks. Use standard GitHub Actions for release CI, native Mac checks,
   nightly WPT and checks requiring its environment. Main checks run in batches
   every four hours. Track pushes until the next batch covers them. Do not
   dispatch per push. For an urgent release, run `gh workflow run main-checks.yml
   --ref main` once. Inspect failed runs before retrying. Keep the preview
   updater's release and startup checks enabled.
4. The laptop has a daily data limit. Never upload the whole working tree.
   Keep logs and screenshots on the runner; bring back short summaries.
5. Use OpenAI models only. At most five agents may run at once, including the lead.

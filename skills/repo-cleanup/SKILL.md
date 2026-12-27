---
name: repo-cleanup
description: >-
  Use when the user asks to clean up what a git repository tracks: working files committed by mistake, such as screenshots, agent plans, decision logs, scratch notes, logs, caches and build output. Untracks them, keeps the local copies, adds ignore rules and makes one local commit. Not for `git clean`, unused code or rewriting history.
---
# Repo cleanup

Make git track only what belongs in the repository. Files leave the index and stay on disk. If the user asked only to look, stop after step 3 and report.

## Limits

- Never run `git clean`, `reset`, `stash`, `restore` or `checkout` here, and never `git rm` without `--cached`.
- No history rewriting, no push, no other branches, no code changes.
- When unsure about a file, leave it tracked and list it for the user.

## 1. Look before touching

```sh
git status --short --branch
git diff --cached --name-only            # what is already staged
git ls-files | wc -l
git ls-files -ci --exclude-standard      # tracked although ignored
git log --oneline -10                    # the commit message style
```

- **Something is already staged, or a merge or rebase is under way:** stop and ask. The cleanup commit would swallow it.
- **Unstaged changes:** leave them alone. If `.gitignore` or another file you need to edit has some, ask before editing it.

## 2. Review every tracked path

Go through all of `git ls-files`, dotfiles and nested folders included. In a large repository go directory by directory, and keep count so that none is skipped. Judge by purpose, not by name: open a file when its name does not settle it.

| Keep | Candidate for removal |
|---|---|
| Source, tests, fixtures, snapshots the tests compare with | Screenshots and visual-check output (`.polish-shots/`, `test-results/`) |
| Build, CI, lint and package config, lockfiles | Agent plans, decision logs, progress logs, handoff notes |
| Generated files the build or readers use (schemas, vendored code) | TODO dumps, scratch notes, audit and summary reports |
| README, licences and notices, CONTRIBUTING, SECURITY, CODE_OF_CONDUCT, CHANGELOG | Logs, temp files, caches, build output |
| Docs for users and contributors, architecture decision records included | Editor and OS junk (`.DS_Store`, `Thumbs.db`) |
| Agent instructions already tracked (AGENTS.md, CLAUDE.md, rules, skills) | One-off debug scripts |

Names mislead both ways. A `.log` or `.env` under `fixtures/` may be test data, `REVIEW.md` may be read by a tool, and a file called `report.rs` is source. Shared editor settings (`.vscode/`) are often deliberate: ask.

**Secrets.** Look for `.env` files, private keys and tokens. Print only the path and line, never the value. Placeholders in tests are fine. On a real one, stop and tell the user the path: it has to be revoked, because untracking does not take it out of history.

## 3. Prove that nothing uses a candidate

For each candidate search for its name, its folder and any pattern that would match it:

```sh
git grep -nF -- '<file name>'
git grep -nF -- '<folder>/'
```

Also read the places that use files without naming them: globs in build scripts and tests, `COPY` in a Dockerfile, package file lists (`files`, `include`, `MANIFEST.in`), docs navigation. If something uses it, keep it. A mention in another candidate does not count; a changelog entry is history, not use.

`git log --format='%h %ad %s' --date=short -- <path>` often shows whether a file was added on purpose.

**No candidates left?** Say so and change nothing. Do not make an empty cleanup or a commit whose message claims one.

## 4. Save what readers need

If a candidate holds something users or contributors need and no doc has it, move that part, shortened, into the README or the doc that owns the subject. Create no new notes file.

## 5. Untrack and ignore

```sh
git rm --cached -- <file>...
git rm -r --cached -- <folder>
```

- Add narrow entries to `.gitignore`: `/.polish-shots/`, `/DECISIONS.md`. Never `*.md`, `*.png` or a pattern that would hide a legitimate file. A one-off file that will not come back needs no entry.
- Personal or machine-only junk belongs in the user's global ignore file; suggest it, do not edit it.
- If AGENTS.md or CLAUDE.md exists and has no such rule, add one line where it fits: "Don't commit screenshots, plans, decision logs or other working files." When one only points to the other, edit the one with the content.

## 6. Check, then commit

```sh
git add -- .gitignore <docs you edited>
git diff --cached --stat
git ls-files -ci --exclude-standard      # nothing new: no ignore rule hides a tracked file
git status --short
```

- Every removed file is still on disk, and the staged diff holds nothing but the cleanup.
- When more than notes and pictures went, run the project's build and tests. They still see the local copies, so for anything that could matter, test a clean checkout of the commit instead: `git worktree add --detach <temp dir> HEAD`, then remove that worktree.
- Commit the index with a plain `git commit -m`. Do not pass paths to `git commit`: it takes those files from disk, so the ones you untracked stay in the commit.
- Follow the project's message style, for example `chore: stop tracking working files`. The message says what the commit does; when only a rule was added, say that.

## Report

In the reply, not in a file:

- what was untracked, grouped, with the number of files;
- what moved into docs, and where;
- files you were unsure about, each with the question to answer;
- the commit hash, and that it is not pushed;
- this warning when anything was untracked: the files stay on this machine, but git deletes them from other checkouts when those pull the commit. They also remain in history.

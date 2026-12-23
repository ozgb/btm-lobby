# Agent instructions

## Before opening a pull request

Run `/code-review` on the branch and address its findings before creating the PR. Fix each real
finding; if you leave one unfixed, say why in the PR description.

Pick the review level to fit the diff:

- `low`: docs, comments, config tweaks, or small mechanical changes.
- `medium`: an ordinary feature or bug fix confined to one area.
- `high`: changes spanning several crates or modules, or touching networking, persistence,
  concurrency, process spawning, or downloads and archive extraction.
- `xhigh`: large or risky changes where a missed bug would be costly.

Don't choose `max` or `ultra` yourself; use them only when the user asks.

## Screenshots

A PR that changes the UI includes at least one screenshot in its description. It doesn't need to cover
every change, only give an idea of them.

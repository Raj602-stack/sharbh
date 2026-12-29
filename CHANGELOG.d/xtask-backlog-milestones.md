section: Fixed
* Sort `plan/` backlog milestones by SemVer in `cargo xtask backlog next` and `backlog list`. The order compared milestone strings, so `v0.10.0` sorted before `v0.2.0` and `v0.1.0` sorted before `v0.1.0-alpha.1`. Wildcard milestones such as `v0.0.x` keep their place, and items without a milestone still sort last.

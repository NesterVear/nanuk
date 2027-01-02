# Workflow preferences

- Makes his own git commits; the assistant should prepare changes but not commit on his behalf. Confidence: 0.95
- Wants documentation split into two tiers: internal/team docs vs public/user docs; internal docs must not be committed or pushed to GitHub. Confidence: 0.9
- Prefers shipping the ISO as a regular release and iterating on feedback rather than labeling it beta/pre-release. Confidence: 0.7
- Wants system updates delivered via `nanuk update` (pull repo + redeploy) without requiring users to reinstall packages or rebuild the ISO. Confidence: 0.75
- Wants the ISO to install the latest package versions at build/install time rather than pinned versions. Confidence: 0.7
- Wants internal documentation to include a short usage guide for each default program and an explanation of why that program was chosen over its alternatives. Confidence: 0.85
- Prefers to test changes locally on his own machine (following `main`) before promoting them by moving the `stable` release tag (formerly named `estable`). Confidence: 0.9
- Wants updates to refresh shipped config so the installed copy never drifts from the repo (e.g., a renamed LazyVim plugin persisted on the machine after the repo was already fixed); prefers fixing the root cause (make `nanuk update` redeploy it) over patching only the installed file. Confidence: 0.65
- Wants the update indicator to be driven only by new Nanuk repo versions (not system/AUR/flatpak updates), while the actual update run still refreshes the whole system (`-Syu`). Confidence: 0.7
- Prefers granular updates: when he only changed a Nanuk module, `nanuk update` should be able to skip the full system refresh (`pacman -Syu`, AUR, flatpak) instead of always updating everything. Confidence: 0.75
- Wants applications to exit gracefully/save their session before power-off or reboot (dislikes apps reporting an improper close, e.g., Firefox offering to restore the session). Confidence: 0.6

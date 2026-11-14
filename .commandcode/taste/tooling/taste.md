# Tooling preferences

- Prefers the Limine bootloader for its simplicity. Confidence: 0.8
- Prefers kitty as the primary terminal (foot removed; ranger kept as an extra). Confidence: 0.7
- Keeps databases inside containers; avoids installing host database servers (e.g., no MariaDB). Confidence: 0.7
- Distribution is aimed at programmers and 3D designers. Confidence: 0.8
- Prefers low-frequency update polling (24h) over frequent checks (30min). Confidence: 0.6
- Uses Hillstone SecureConnect VPN (which depends on Ubuntu's os-release identity) and Tailscale; their configuration must survive migrations/system changes. Confidence: 0.8
- Prefers zoxide as the default directory-jumping tool (installed by default, activated in the shell). Confidence: 0.8
- Prefers Obsidian as a key note-taking app (installed by default). Confidence: 0.7
- Prefers VLC as the default media player. Confidence: 0.6
- Prefers Arch Linux over Ubuntu; only uses the Ubuntu os-release (text-only) as a temporary workaround to install the VPN, then reverts to the real Arch identity and verifies the VPN still works. Confidence: 0.85
- Wants LibreOffice (fresh + Spanish locale) included in the default package set, not left as an optional extra. Confidence: 0.7
- Prefers Bitwarden (self-hosted/Vaultwarden) over KeePass as the password manager. Confidence: 0.8

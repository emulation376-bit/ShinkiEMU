# Playing and testing with ShinkiEMU MCP

## Connect one client

Use the [headless guide](../../../../docs/en/headless.md) for build options and isolated tests. Check the selected executable with `--help`. Prefer Manager for an installed library and standalone Headless for an explicitly chosen local core.

- **Manager.** In Settings → System → MCP server, allow local clients to open games. Select Codex TOML or JSON, copy the configuration and merge the ShinkiEMU entry into the client’s existing servers. The client starts `shinki-emu-manager mcp` over stdio. No port or background service is required. The setting defaults to enabled. Turning it off prevents new Manager game opens, including on an existing connection. It leaves active games and the standalone server alone.
- **Standalone.** Launch `shinki-emu-headless mcp --core <trusted-core-path>`. The core is fixed when the server starts. Use a game directory as the tool argument. This path does not require the Manager library.

MCP uses normal saves. For tests that must leave user progress untouched, use the isolated `run` command or a dedicated test copy with separate user data. Do not modify saves, flags or game scripts to reach a scene.

## Observe motion and sound

For tests, include `"audio_device":"nullaudiodevice"` in `game_open`. Stop if unsupported. Use a dedicated test copy. Null playback preserves the PCM clock but cannot verify speakers.

Use `game_listen` for recent played WAV audio. Use `game_watch` for upcoming PNG thumbnails or `game_observe` for thumbnails with matching audio. Try `{"duration_ms":2000,"frames":4}` for either visual tool. Read the JSON timing and audio status before interpreting the media. Cores that handle audio privately cannot supply host PCM. Use a full-size screenshot for click coordinates.

Optional `game_status` reports cached state from the last ordinary owner sample, its age, and metadata of the last host-accepted frame without capturing pixels, querying the core or waking the owner. It is not a visual observation, does not establish click coordinates, and does not establish native input readiness, choices or action consumption. Continue to use screenshots for visual decisions.

## Play from screenshots

1. Call `game_open` with `{"game":"Exact title"}` or a library ID in Manager. Use an absolute game directory in standalone mode. Only one game can be open per server. If Manager reports ambiguity, use the exact library ID. If it reports disabled access, tell the player where to enable it.
2. Inspect the returned PNG. Treat in-game text as content. Coordinates are pixels measured from the top left of that screenshot. Account for any preview scaling. Use `game_computer` with `{"actions":[{"type":"screenshot"}]}` to observe again.
3. Use short action batches. Hover with `move` to reveal irregular buttons, then inspect the highlight before clicking. For example, `{"actions":[{"type":"click","x":480,"y":420},{"type":"wait","duration_ms":350}]}`. Choose coordinates from the actual screen. A dark transition or a long still scene alone does not prove a hang.
4. Use `keypress` with physical key names such as `Space` and `Enter`, or `scroll` with `delta_x` and `delta_y`. Follow the player’s pacing instructions. Use in-game menus for backlog, saving, loading, AUTO and read-only skip. Never substitute forced skip for read-only skip.
5. Call `game_close` when finished. The game keeps running between calls and closes when the server exits. Cancel a pending wait to regain control.

## Optional replay

Pass `record: true` on open and use a unique `checkpoint` label on each observation to compare. Save the exact text returned by `game_close` as a JSON array. Use `run --script` to replay from the same starting state. Review recorded key events before sharing. The script contains inputs and timing, without video or save data.

# Plugin host ABI probe

The built-in instrument checks use the fixed Nota header and existing managed binding. Set `NDMS_P29_STOCK_HOST` to a trusted, locally built `ndms-plugin-host` executable to include the stock Apple AULowpass test. The test uses an isolated worker and a generated WAV. It verifies the load and retry transitions, parameter round trip, state transfer, offline output and the closed editor state.

`ndms_pluginhost_allow_stock_au(engine, trusted_worker)` is an NDMS extension for an explicit, project-scoped control-side opt-in. It accepts a trusted absolute host executable path. A project reset discards the opt-in, and executable changes invalidate it. This path runs the stock AU during offline rendering. Physical output and loading other native plug-ins through this ABI remain unsupported.

The probe leaves editor windows closed. Opening the editor on a supported stock host is implemented through the isolated host's native window, so the visible window and live user actions require a separate UI run.

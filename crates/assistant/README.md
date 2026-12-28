# Local assistant

The desktop Assistant includes manual search and an optional local model. Start an existing OpenAI-compatible server or Ollama on a numeric loopback address. Choose its protocol and enter its socket under **Local model**. Select **List models** to request available model names, or enter the name directly. Select **Enable local model** to configure the connection. Review the exact message and its destination before choosing **Send to local model**. Ask sends the entered text. Act also sends the current tempo and the selected track's name, volume, pan, mute, and solo values. Model settings and prompts are held in memory for the open session.

Act shows the current and proposed values for tempo, track name, volume, pan, mute, and solo. The preview includes changes caused by the mixer's mute and solo interaction. **Apply as one edit** commits the displayed changes, and Undo restores the previous values. Cancel, Disconnect, closing the Assistant, and changing projects discard outstanding requests. Undo and Redo cancel the current turn. During recording, the Assistant switches to manual search in Ask and discards outstanding requests and previews. A cancelled HTTP request can still occupy the local connection until it finishes or reaches its timeout.

Run the offline fixture tests with unchanged cached build dependencies.

```sh
CARGO_BUILD_JOBS=1 cargo test --locked --offline -p ndms-assistant
```

To verify against existing local weights, start a fresh private OpenAI-compatible server with model ID `p27-verified-model`. Use only an already installed runtime and model. Point the harness at that server's numeric loopback socket.

```sh
CARGO_BUILD_JOBS=1 cargo run --locked --offline -p ndms-assistant --example p27_local -- 127.0.0.1:8080
```

The harness uses an in-memory project, submits a read-only Ask, and checks a model-generated two-edit Act preview, cancellation, approval, and one Undo. It reports assertions without printing prompts or answers. Run the server with request and response logging disabled.

The desktop acceptance test is ignored by default. Run it only with an approved local inference server and installed weights. Keep request and response logging disabled. The test sends one generated Act prompt for a synthetic project, verifies and applies the model's preview, and checks that one Undo restores the entire manifest.

```sh
NDMS_P27_APPROVE=1 NDMS_P27_PROTOCOL=ollama NDMS_P27_SOCKET=127.0.0.1:11434 \
NDMS_P27_MODEL='<installed-model-id>' CARGO_BUILD_JOBS=1 \
cargo test --locked --offline -p ndms-desktop --bin ndms-desktop -- \
  connections::assistant::tests::approved_local_model_act_reverts_with_one_undo --ignored --exact
```

Set the protocol to `openai` and supply the corresponding numeric loopback socket for an OpenAI-compatible server.

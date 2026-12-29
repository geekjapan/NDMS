<!-- SPDX-License-Identifier: AGPL-3.0-only -->
# Synthetic TLS material

`ca.pem` is a made-up authority. Its key was thrown away, so nothing more can be signed with it.
`server.key` belongs to the three made-up certificates here and protects nothing. Only the
loopback servers in `../network.rs` use it.

- `server.pem` names localhost and 127.0.0.1.
- `other-name.pem` names models.example.
- `expired.pem` ran out in 2021.

//! Outbound iroh connection to the Hub (ALPN `turnout_protocol::rpc::ALPN`). OWNER: W4.
//! Control stream: `StreamHeader::Control` -> `DaemonToHub::Hello` -> `Welcome`; then
//! dispatch `HubRequest`s to runner/provider, send `DaemonEvent`s, replay outbox; accept
//! hub-opened `Pty`/`Vnc`/`Tcp` streams. Exponential-backoff reconnect.

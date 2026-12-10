# Plan: serve the page with hyper, keeping connections open

Status: done and tested here (2026-12-10); not yet run on the NAS.

Replaces the hand-written HTTP handling. Routes, sign-in, allowed addresses and what each request does
stay as they are.

## Shape
- hyper (HTTP/1.1 only) on a small tokio runtime, tokio-rustls for HTTPS.
- Request handlers stay ordinary blocking code, run on tokio's blocking threads. The database layer
  does not change.
- Handlers return a reply instead of writing to the socket. File previews and downloads are streamed.

## Rules that must still hold
| Rule | How |
|---|---|
| Nothing is read beyond the headers until the sender is checked | handlers ask for the body, with a size limit, after their checks |
| Headers at most 16 KiB | hyper's buffer limit |
| No chunked request bodies, no repeated Host or Content-Length | refused before any handler |
| A request must arrive in time | time limits on the handshake, headers and body |
| A client that stops reading is dropped | a time limit on each write |
| Nothing of yours is cached | `no-store` on everything except the page files and versioned answers |

## New with open connections
- A refused request (any 4xx) closes its connection, so leftover bytes are never read as a request.
- A connection with no new request for 10 seconds is closed.
- At most 128 connections; past 96, each is closed after its answer so new ones can get in.
- The agent bridge already asks for the connection to be closed, so older bridges keep working.

## Tests
Two requests on one connection; hidden second request after a refusal; chunked, repeated and oversized
headers; idle and half-sent requests; many idle connections. Then the existing server tests, the page in
a browser, and a Linux build.

## Going back
`git revert` of the one commit, or install the previous build. No change to the database.

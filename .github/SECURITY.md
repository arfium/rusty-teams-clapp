# Security Policy

Teams signs in as the person, keeps their Microsoft session in a browser profile on their
machine, and acts on their account. That is where security matters here.

## Reporting a vulnerability

**Do not open a public issue.** Use GitHub's private vulnerability reporting:
[Security → Report a vulnerability](https://github.com/arfium/rusty-teams-clapp/security/advisories/new).

Expect an acknowledgement within 72 hours. Please allow a reasonable window to ship a fix
before publishing details.

## Scope

- Where the sign-in browser profile, the cache and downloads are written (`src/home.rs`,
  `src/files.rs`) and what `auth logout` erases.
- The browser's debugging port and which browser it adopts (`src/connect.rs`).
- The command line and the MCP server: what a verb or a tool can reach (`src/`).

Report to [rusty-teams](https://github.com/danieldaeschle/rusty-teams/security) instead for
the engine, the session and the sign-in browser code under `rusty-teams/`, which this
package ships unchanged. Out of scope: the Clatch launcher itself (report to
[arfium/clatch](https://github.com/arfium/clatch/security)).

## Supported versions

The latest `0.x`. Pre-1.0, fixes land on `main` and ship in the next release; no backports.

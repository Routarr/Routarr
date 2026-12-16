# Security

Routarr holds credentials for the Radarr and Sonarr instances it manages, and it
writes to them. That makes two things worth stating plainly before anything
else: how to tell us about a problem privately, and what the application already
does about the obvious ones.

## Reporting a vulnerability

**Do not open a public issue.** Use GitHub's private reporting instead:

> **Security** → **Report a vulnerability**, at
> <https://github.com/Routarr/Routarr/security/advisories/new>

That opens a private advisory only you and the maintainer can read.

This is a single-maintainer project, so please do not expect a same-day reply.
What you can expect:

- **Within 7 days**, an acknowledgement that the report was received.
- **Within 30 days**, a decision: whether it is a real issue and, if it is,
  what the fix will be.
- **Disclosure with the fix**: a release, with the advisory published
  alongside it, crediting you unless you would rather not be. If no fix is out
  90 days after the report, the advisory is published then, with what an
  installation can do meanwhile.

A weakness the project finds itself in a released version is disclosed the
same way when its severity is Medium or above: an advisory naming the versions
it affects, published with the release that fixes it. Every security fix,
whatever its severity, is listed in that release's notes. No advisory is
published for a weakness only 0.1.x had.

Useful in a report: what an attacker needs to be able to do first (reach the
port? already have the API key? control a Radarr the instance talks to?), and
what they get out of it. A concrete request or a short reproduction is worth
more than a scanner's output.

## Supported versions

Only the newest release is supported and there is no back-porting to an older
line: a fix ships in the next release, a patch of the newest minor when it
cannot wait for the next one. Write a report against that version, or against
`main`. A security fix in the base image, Alpine, ships in a patch release of
its own rather than waiting for the next change to Routarr. While `main`
already holds the next minor, such a patch is made on the newest minor's
release branch, `release/X.Y` (the versions policy and the release branches are
in [CONTRIBUTING.md](CONTRIBUTING.md#versions)).

| Version        | Supported |
| -------------- | --------- |
| newest `0.x.y` | ✅ |
| older releases | ❌ (upgrade to the newest) |

## Verifying an image

Every image a release publishes has a signed attestation of how it was built:
by which workflow, at which tag, from which commit. It is kept in GitHub's
attestation store, not pushed to the registry beside the image, so a verifier
reading the registry alone finds none. GitHub's CLI checks it against the
image's digest, without trusting this repository's word for it:

```bash
gh attestation verify oci://ghcr.io/routarr/routarr:<version> \
  --repo Routarr/Routarr \
  --signer-workflow Routarr/Routarr/.github/workflows/release.yml
```

It passes only for an image the release workflow of this repository built,
and `--format json` names the tag and the commit. The registry does hold the
list of the image's packages, the Rust crates of the binary and the Alpine
packages, which an image scanner reads. Their licences, and those of the
packages the interface bundles, are in
`/app/frontend/dist/third-party-notices.txt`, which the About dialog links.

## Verifying a package

Each file a release attaches, the tarball, the deb, the rpm, the Windows
installer and zip and the macOS package, has the same attestation, checked
against the file itself:

```bash
gh attestation verify routarr_<version>-1_amd64.deb \
  --repo Routarr/Routarr \
  --signer-workflow Routarr/Routarr/.github/workflows/release.yml
```

The rpm, the `SHA256SUMS` every release lists its files in, and the apt and dnf
repositories of packages.routarr.app are signed with one key, published there
as `routarr.asc`. `gpg --show-keys routarr.asc` prints its fingerprint, which
has to be:

```text
31E112FC49509D0DBFFA9625C3D252F7F3973A5A
```

apt and dnf then check every signature against it. A package's notices are in
`/usr/share/routarr/frontend/third-party-notices.txt`, on Windows in
`third-party-notices.txt` beside `routarr.exe`, and on macOS in
`/usr/local/routarr/third-party-notices.txt`.

## What is already in place

Stated so a report can skip what is covered, and so a gap is easier to see.

- **Authentication is on by default.** With no `ROUTARR_API_KEY`, one is
  generated at first start into `routarr.api_key` (0600, beside the database),
  whose path the log names. Two modes ask for no credential, and each has to be asked
  for: `ROUTARR_AUTH=none` runs open, and `ROUTARR_AUTH=external` leaves the
  sign-in to a reverse proxy, so its port must reach that proxy alone.
- **The API key can be replaced or withdrawn without a restart.**
  `POST /auth/api-key` mints a new one and returns it exactly once (no route
  reads a key back), and `DELETE /auth/api-key` removes it, refusing in
  `apikey` mode where it is the only way in. Both are refused while
  `ROUTARR_API_KEY` is set: the variable wins, so a key minted here would live
  until the next restart and no further. A leaked key is therefore revoked in a
  click rather than a maintenance window, and the sessions it opened end with it,
  as they do whenever the key changes, by the variable or its file at a restart.
- **A session proves itself again before it makes a key.** Replacing or
  withdrawing the API key, making an application key and downloading a backup
  archive, which carries the master key and the API key, ask for the current
  password in `forms` and for the key in `apikey`: a session left open on a
  shared machine would otherwise make a key that outlives it, or carry the
  existing ones away. A wrong password
  counts toward the wait of its address, as a failed sign-in does. In `oidc` the
  sign-in has to be less than ten minutes old, and an older one is sent back to
  the provider with `max_age=0`, whose `auth_time` is then checked. A key sent
  in a header is its own proof.
- **The browser holds no key.** In `apikey` mode the key is typed once and
  exchanged at `POST /auth/key-session` for a session cookie, under the same
  rules as a `forms` session, and the page's scripts never read it again. A
  key a browser stored before is exchanged once and removed.
- **An application key reaches only what its scopes grant, in every mode.**
  The owner makes one per application on the Applications screen. It reads,
  and may also operate (sync, simulate, apply, revert, run the rule tests,
  take a backup), write (exceptions) or configure (rules, categories, folder
  mappings, declared destinations, rule tests), each granted on its own. It
  reads an instance without its Arr key or its webhook address. A route no
  scope names is refused to every such key: the settings, adding or changing
  an instance, a backup archive and the keys themselves stay the owner's,
  since an archive holds the key that seals every secret. It answers only the
  guardrails it was given and moves files only if allowed, so a question it
  may not answer comes back marked for a person. Its token is shown once and stored as a SHA-256
  hash, and a revoked or unknown one is refused even in `none` and `external`,
  where a request with no key at all is let through.
- **An application key is bounded in what it can make Routarr spend.** It asks
  at most ten times a second past a burst of fifty, and is answered `429` with
  `Retry-After` beyond. A title no Arr knew is not asked about again for ten
  minutes, since each lookup reaches the Arr's own metadata service. A
  backup it takes is named apart, kept under a count of its own and taken ten
  minutes after the last at the earliest, so a loop removes none of the owner's
  archives and does not hold the schedule off. An exception's reason holds 500
  characters and an installation 1000 rules, whoever writes them.
- **What an application wrote is its own by its key, not its name.** Each task,
  decision, move, exception and rule test records the key that asked beside its
  name, and a key reads its own name there and nobody else's: a key made under
  the name of a revoked one reads the revoked one's records as anybody's. A key
  cannot carry the names History shows for the account or the master key.
- **A notification can be signed.** With a signing secret, generated in the
  settings and shown once, every delivery carries Standard Webhooks headers:
  an HMAC-SHA256 of its id, its timestamp and its body, so a receiver can
  refuse a message nobody signed or one replayed later. The secret is sealed
  like an Arr's key and left out of a configuration export, and the one it
  replaces signs beside it for a day.
- **The generated key and the generated password stay out of the log.** The
  log names the file holding each, which only the container's user reads, and
  `docker exec routarr cat /config/routarr.api_key` prints the key: a line in
  `docker compose logs` lives as long as the logs do, and a log shipper keeps
  every line it is sent.
- **`/auth/login` bounds what it can be made to spend, and locks nobody out.**
  It is public and argon2id is deliberately expensive, in time and in memory
  (about 19 MiB per check), so the cost that makes a password hard to guess also
  makes the endpoint expensive to serve. At most two checks run at once, at most
  ten requests sit inside the endpoint, and one address holds at most three of
  them. The rest are answered `503` with a `Retry-After` of one second. The hash
  runs on a blocking thread, never on the async runtime, so a burst of sign-ins
  cannot stall the interface, the scheduler or the webhooks. A password shorter
  than the twelve-character minimum is refused without hashing, since it cannot
  be the stored one. The permit and the queue slot are held by the *hash* rather
  than by the request: a blocking task cannot be cancelled, so a client that
  hangs up would otherwise return them while the work it started ran on, and a
  flood of abandoned connections would start one argon2 each up to the size of
  the blocking pool.

  The sustained rate is bounded per address, never per account. After five
  failed sign-ins within fifteen minutes, an address waits thirty seconds
  before its next attempt, and every failure after that doubles the wait, up to
  fifteen minutes. An attempt sent while waiting answers `429` with
  `Retry-After` and is checked against nothing, the right password included. A
  success forgets the failures, and so do fifteen quiet minutes past the last
  wait. An IPv6 client counts by its /64, the block one subscriber is given, for
  this and for its share of the queue. A lockout of the account itself would
  hand anybody who reaches the port a way to deny sign-in to the only account
  there is: the owner signing in from another address does not wait. Behind a
  reverse proxy, list it in `ROUTARR_TRUSTED_PROXIES`, or every client shares
  the proxy's address and its wait. List the proxy's own address, fixed on its
  network: every peer inside a listed range, such as `172.18.0.0/16`, chooses
  the address its sign-ins count against, each container of a shared Docker
  network included, which the start says.
- **The `forms` mode stores its single password with argon2id** and opens opaque
  server-side sessions, never signed tokens: revoking one is a delete, which a
  self-validating token cannot offer. A session is stored by the SHA-256 digest
  of its id, so a copy of the database opens none. The cookie is `HttpOnly`,
  `SameSite=Lax` and scoped to the mount point, and named `__Host-` over TLS at
  the root of a host, so no other subdomain and no plain `http://` page can set
  it. A write carrying it is refused when the request states an origin that is
  not this one. An origin `ROUTARR_CORS_ORIGINS` lists counts as this one, so
  each one listed is trusted as much as Routarr's own pages. A browser sends it
  to every service of the same host name whatever its port, whose pages are the
  same site: give Routarr a host name of its own when the other services of the
  host are not trusted. A request another origin sets off, the same site
  included, never starts a probe.
- **A session ends on its own, in use or not.** About a week without a request,
  and at the latest thirty days after it opened, or twenty-four hours through
  an OpenID Connect provider, so a provider that removes a person is followed
  within a day. It ends at once when what opened it changes: a start with other
  OIDC lists ends every session the earlier ones opened, and a new API key the
  sessions the old one opened, however it was replaced. The Settings screen
  lists every live session, how it was opened and when it was last used, and
  ends one or all of them.
- **Changing the password asks for the current one** and ends every session
  the old one opened, the browser that changed it given a new one. It removes
  `routarr.password`, which held the first one, and can revoke every
  application key and replace the API key with it, for a password that leaked.
  `routarr reset-account --revoke-keys` does the same for an owner locked out,
  replacing the API key only where there is one, which the running server
  accepts until it restarts. Outside `forms` the command refuses, unless
  `--force` resets the account for a later switch to `forms`.
- **In `none` and `external` modes a write with no API key is refused when the
  request states an origin that is not this one.** An origin
  `ROUTARR_CORS_ORIGINS` lists counts as this one, so each one listed is trusted
  as much as Routarr's own pages. Nothing else stands between
  a page of another site and the API there: `none` asks for nothing, and in
  `external` the proxy in front has already signed the browser in.
- **In `none` mode a request sent to a host name Routarr does not know is
  refused.** A page of another site can make its own name resolve to Routarr's
  address (DNS rebinding), and the browser then calls that origin its own.
  Routarr answers to an address, `localhost` and the names
  `ROUTARR_ALLOWED_HOSTS` lists. In `external` mode the proxy decides which names
  reach it, so the port is bound to the proxy alone.
- **The `oidc` mode lets in the people the operator names, and nobody else.**
  A provider left at its defaults lets every account of its directory use
  every client, and a family member's account for another service would sign
  in with full access. Routarr compares the token's `sub`, which the provider
  never changes, with `ROUTARR_OIDC_ALLOWED_SUBJECTS`, and its groups with
  `ROUTARR_OIDC_ALLOWED_GROUPS`. Naming neither stops the start, unless
  `ROUTARR_OIDC_ALLOW_ANYONE=true` says that every account of the provider may
  sign in, which Diagnostics then states. A session records the person's name
  beside their `sub`, since many providers let a person change the name.
- **The `oidc` mode can let people in to read alone.** The people
  `ROUTARR_OIDC_READ_SUBJECTS` and `ROUTARR_OIDC_READ_GROUPS` name reach the
  routes the read scope of an application key reaches (the library, proposals,
  history, tasks, rules and their tests, categories, folders, exceptions,
  sources, backup list, metrics and instances without their keys) and are
  refused everything else with `403` and `read_only`. Like such a key, a reader
  reads no one's name but their own where a screen says who acted. Someone the
  full lists name too has full access.
- **The `oidc` mode runs the authorization code flow with PKCE**, checks the
  issuer, the audience, the expiry and the nonce it generated. An attempt
  travels in a cookie sealed with the master key, so the public route that
  starts one writes nothing on the server and a flood of them evicts nobody's
  sign-in. The provider spends a code at its first exchange and the callback
  clears the attempt's cookie, so a code cannot be presented twice. The ID
  token's signature is deliberately not verified: it arrives in the body of a
  request this server made to the token endpoint over TLS with its client
  secret, which OpenID Connect Core §3.1.3.7 accepts in place of the signature
  for exactly this flow.
- **The API key and the webhook token are compared in constant time**
  (`subtle::ConstantTimeEq`), on both accepted header forms. A webhook token
  that does not match answers 404 rather than 401, so it does not confirm
  whether the instance exists.
- **One webhook delivery is handled at a time per instance, and at most four
  wait behind it.** Beside the sign-in, that route is the only one that does
  work for a caller holding no key and no session, and each accepted call costs
  a request to the Arr, a metadata fetch, a simulation and, with automatic
  application armed, a write. The token travels in the URL unless the Arr sends
  it as the `X-Routarr-Token` header (Radarr 5.16 and Sonarr 4.0.11 on) or as
  the password of Basic credentials (any release), which the Instances screen
  offers. In the URL it is in the reverse proxy's log and in the Arr's own. An
  Arr delivers sequentially and waits for each response, so a season import
  never has two in flight. A delivery that finds the instance busy takes a place
  in its queue and waits up to twenty seconds for its turn, first come first
  served, since an Arr does not retry what it considers delivered. Anything past
  the four places is acknowledged without work. A flood therefore costs one
  worker and four waiters, and a newcomer never passes a delivery already
  waiting. It does not bound a slow sequential caller, which costs exactly what
  a real import costs: rotate the token from the Instances screen if one is
  suspected.
- **Arr API keys are sealed with AES-256-GCM** and never returned. The interface
  shows `•••• (encrypted)`. Webhook tokens are the exception, stored in clear,
  since the Instances screen shows each webhook address: once a copy of the
  database or an unencrypted archive leaves your hands, rotate them there. A passphrase given as `ROUTARR_SECRET_KEY` is
  stretched with Argon2id and a salt the installation keeps in its database, so
  a copy of the database or of a backup costs an Argon2id computation per
  phrase guessed, and one phrase is another key on another installation.
- **A start never replaces a master key it has lost.** With the database
  holding sealed values and `routarr.key` missing or empty, as when
  `routarr.db` is copied alone to a new volume, the start stops and names the
  file: a new key would open none of them, and every instance and source would
  fail behind a start that looked clean. `ROUTARR_ALLOW_NEW_MASTER_KEY=true`
  makes a new key anyway, and the credentials are entered again. The key files
  are written beside, flushed and renamed into place, so a power cut leaves the
  previous key or the new one, never an empty file. A configuration bundle
  carries none of them, sealed or not: ciphertext is meaningless under another
  installation's master key, so the destination would store a blob it can never
  open while reporting the source as configured. An instance it creates says it
  waits for its key.
- **A backup that does not carry the master key says so before it is applied.**
  An installation whose key lives in `ROUTARR_SECRET_KEY` has no key file, so
  its archives contain none, and restoring one elsewhere leaves every sealed
  credential unreadable. The manifest records it, the restore returns it, and
  the interface warns on it rather than reporting a plain success.
- **Archives can be sealed with a passphrase.** Set on its own in the
  settings, typed twice and with the proof a key asks for, and sealed with
  the master key like any credential, it encrypts every archive: a key
  derived with Argon2id (64 MiB, three passes, a salt of its own), then
  AES-256-GCM in chunks of 64 KiB under the STREAM construction. A chunk
  altered, moved, dropped or added does not open, and a damaged header is
  told apart from a wrong passphrase. What a backup, a restore or a
  conversion holds in the clear is written beside the database, in a
  directory only the server's user reads, and never in the backup folder.
  Changing or removing the passphrase converts the archives on disk: the pass
  goes past an archive it cannot convert, one sealed with an older passphrase
  is left as it is, and what a stop interrupts is sealed at the next start. A
  restore keeps today's passphrase, asks for the archive's when the
  installation does not hold it, and refuses an archive named as encrypted
  that is not. `routarr decrypt-backup <archive> <zip>` writes one opened,
  outside the backup folder. A passphrase that cannot be opened takes no
  archive at all, and is said in the warnings. A copy of the backup folder
  made before the passphrase was set stays as readable as it was.
- **A restore brings back no credential withdrawn since the backup.** An
  application key revoked, a signing secret replaced, the master API key
  rotated, the password changed or an instance's webhook token rotated stay as
  they are today, and every session the archive held is closed. Going back to
  last night undoes the damage of a leaked key, not its revocation. The
  database a restore replaces is kept beside the restored one, as
  `routarr.db.pre-restore`, and listed on the Backups card until it is deleted
  there or the next restore replaces it. When the restore brings another master
  key, the one that opens the database set aside is kept beside it, as
  `routarr.key.pre-restore`, as secret as the key, and goes with it: a key
  withdrawn on purpose survives on disk only as long as the way back it opens.
- **The application makes no outbound request nobody asked for.** No telemetry,
  no fonts from a CDN, no analytics. Every response carries a CSP whose
  `connect-src` is `'self'`.
- **Redirects are followed only within the same origin** (scheme, host *and*
  port), because the Arr credential travels in a custom `X-Api-Key` header that
  no HTTP client knows to strip on a cross-origin hop. The one exception is an
  `http` → `https` upgrade **on the same port, or the canonical 80 → 443**.
  Written as any `http` to any `https`, it would carry the key from an Arr on
  one port to whatever answers on another, on the host where every homelab
  service lives. A downgrade to cleartext is refused even when the host and the
  port are unchanged. The policy is applied when the client is built, or the
  server does not start: reqwest's defaults follow ten redirects anywhere with
  no timeout, so a fallback would silently discard both properties on the one
  path that carries a credential.
- **Nothing is sent to where a cloud host's metadata service answers**, handing
  out the machine's credentials: the link-local ranges (169.254.0.0/16,
  fe80::/10), Alibaba Cloud's 100.100.100.200 and AWS's fd00:ec2::254, each also
  written inside an IPv6 address.
  The check is made on the address a connection is about to use, so a name
  that resolves there later is refused as well as an address typed in. The
  loopback and private ranges, where Arrs live, stay reachable, those two
  addresses aside.
- **Transport errors are described from the error's source chain**, never from
  `reqwest`'s own `Display`, which embeds the URL and therefore any `?api_key=`
  in it.
- **The image runs as a non-root user** and carries a HEALTHCHECK.
- **The packages' service runs as a system user of its own**, under a hardened
  unit: it writes its library alone, sees no home folder, holds no capability
  and is held to the system calls of a service. CI installs the deb under
  systemd and rates the unit with `systemd-analyze security`.
- **The image runs under gVisor**, for a host that wants a kernel between
  Routarr and its own (see [OPERATING.md](OPERATING.md#stronger-isolation)). On
  every change to the image, CI runs the whole smoke test under it against an
  amd64 build. A release runs the same test, without gVisor, on each
  architecture before publishing it.
- **Every GitHub action is pinned to a commit**, not to a movable tag, which
  the repository's settings require. The base images and BuildKit are pinned
  by digest, and no release build restores a cache another run wrote.

Adversarial tests live in two files.
[`backend/src/tests/security.rs`](backend/src/tests/security.rs) holds that
authentication cannot be walked around, that user text is data and not SQL, and
that no response carries a decrypted secret.
[`backend/src/tests/webhook_fuzz.rs`](backend/src/tests/webhook_fuzz.rs) throws
about 3 000 generated JSON trees at the webhook, the one route that does work on
a body sent without a key or a session, on the invariant that no input produces a panic or a 500.

## The security log, and fail2ban

Every decision about who may do what, and every change to a credential or a
setting, leaves one line at the target `routarr::audit`: a sign-in made,
refused or held back, a session ended, a key sent that opens nothing, an
application key made, revoked, unknown or past its scopes, a write from
another site, the API key replaced, the password changed, the account reset
from the command line, an archive downloaded, deleted or staged for a
restore, a configuration imported, settings saved, the signing secret
replaced, an instance added, removed or given another address or key, a
webhook token replaced, a webhook sent with a wrong one. A line names the
event, its outcome, who asked and the client's address, never a key, a token,
a password or a code:

```text
2026-10-06T23:04:23.117345918+02:00  WARN request{method=POST uri=/api/v1/auth/login id="5b0f6c1e-3a52-4f7e-9d2c-8e1a4b7c9d03"}: routarr::audit: A sign-in was refused: wrong name or password. event="sign_in" outcome="refused" subject="-" client=203.0.113.9
```

A refused key, an unknown or expired application key, a request past a key's
scopes or to a route the owner keeps, a reader refused, a write from another
site, a name Routarr does not answer to under `none`, a webhook with a wrong
token, a sign-in held back while its address waits, and an OpenID Connect
callback the provider refused or no sign-in of this browser started, which
anyone can send as fast as they like, are written once a minute per address,
an IPv6 one by its /64, with how many came since (`repeated=`). Every sign-in
refused for a wrong name, password or key is written, since Routarr slows them
itself.

The same events are kept in the database for the **Security log** screen,
which only the owner reads: no application key reaches it, whatever its
scopes. It filters by event, outcome, name or address, and exports what it
shows as CSV. They are kept 365 days by default (`security_log_retention_days`
in the settings, 0 keeps them all), and the log lines are not affected.

To ban an address at the firewall, point fail2ban at Routarr's lines and no
other container's, in the text log format. With Docker's `journald` log
driver, whose block `docker-compose.yml` holds commented, the jail reads the
journal entries of the container by its name:

```ini
# /etc/fail2ban/filter.d/routarr.conf
[Definition]
failregex = routarr::audit: .* outcome=\\?"refused\\?" .* client=<HOST>

# /etc/fail2ban/jail.d/routarr.local
[routarr]
enabled      = true
filter       = routarr
backend      = systemd
journalmatch = CONTAINER_NAME=routarr
maxretry     = 10
findtime     = 10m
bantime      = 1h
# A port Docker publishes is filtered in the DOCKER-USER chain.
action       = iptables-multiport[name=routarr, port="9876", protocol=tcp, chain=DOCKER-USER]
```

With Docker's default `json-file` driver, the jail reads the file of this one
container instead, where every quote is written `\"`, which the filter reads
too. A glob over every container's directory would let any other container
that logs a stranger's text, a proxy or an Arr, ban an address of the
stranger's choosing. The directory is named by the container's id, which
`docker inspect --format '{{.Id}}' routarr` prints and which changes when the
container is recreated, so the jail is set again after that:

```ini
# In the jail above, in place of backend and journalmatch:
logpath = /var/lib/docker/containers/<id>/<id>-json.log
```

Behind a reverse proxy, run the jail where the proxy runs, and list the proxy
in `ROUTARR_TRUSTED_PROXIES` so the address logged is the client's and not the
proxy's.

## Known limits, deliberately

Not vulnerabilities to report, but decisions, with reasons.

- **The API key is a full-access credential.** Whoever holds it can download a
  backup, which carries the master key, remove the passphrase that seals it,
  and point a connection test or the outbound notification at any `http(s)`
  address the server can reach, the local network included, link-local
  addresses aside. Treat it as you would the Arr's own, and give another
  application a key of its own instead, which reaches none of that.
- **That includes replacing the key itself.** A key sent in a header is its
  own proof, so a stolen key can rotate itself. In `apikey` mode, where it is
  the only credential, that ends the operator's sessions, and the way back in
  is to read `routarr.api_key` beside the database, which the rotation has
  already written.
  Refusing this would protect nothing, since the same key already downloads a
  backup containing the master key and with it every stored Arr credential.
- **Routarr trusts the Arrs it is pointed at.** It reads what they return and
  acts on it. Pointing it at a hostile server is pointing it at a hostile
  server.
- **One operator, readers, and application keys.** There is one operator.
  Through an OpenID Connect provider, the people `ROUTARR_OIDC_READ_SUBJECTS`
  and `ROUTARR_OIDC_READ_GROUPS` name sign in to read what an application key's
  read scope reaches, and are refused everything else. Each application key is
  limited to its scopes. It is a self-hosted tool for a household,
  not a multi-tenant service, and a permission model beyond the owner, people
  signed in to read alone and application keys limited to their scopes is out
  of scope. What a session mode adds is
  a *name*: the account or the provider's subject is stored beside every
  decision and every write it causes, so "who moved this" has an answer past
  "somebody, manually". The key is one such name, `apikey`, which is how a
  script is told apart from a person, and an application key writes its
  application's name, under the trigger `api`.

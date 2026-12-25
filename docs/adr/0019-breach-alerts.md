---
status: proposed
date: 2026-12-25
decision-makers: ["akei9"]
related: ["#149", "#136", "#202"]
---

# ADR-0019: Breach alerts matched on the device

## Status History

- 2026-12-25 - proposed for maintainer review. Answers the design questions in
  [#149](https://github.com/akei9/arca/issues/149).

## Context

Arca should tell users when a site they keep an entry for has been breached.
[#149](https://github.com/akei9/arca/issues/149) asks for a privacy model before
any check of this kind is built.

Arca makes no network requests today. The webview CSP allows only IPC, and the
macOS build links no HTTP client. [Constitution C8](../CONSTITUTION.md) and
[ADR-0009](0009-local-first-access-constraints.md) keep `vault-core` offline.

"Breach monitoring" covers three separate questions, and each one needs
different data to leave the device:

1. Was a site I use breached? A public list answers this.
2. Is this exact password in a known leak? This needs a value derived from the
   password.
3. Was my email address in a breach? This needs the address.

## Decision Drivers

- No entry, site name, username, email address, or password leaves the device.
- Alerts are off until the user turns them on.
- `vault-core` stays free of network access.
- An alert must not claim more than the data supports.
- No Arca-hosted service.

## Considered Options

| Option | What leaves the device | Verdict |
| --- | --- | --- |
| Download the public breach list and match it locally | Nothing from the vault | Phase 1 |
| Look up password hash prefixes in Pwned Passwords | 5 of the 40 hex characters of each password's SHA-1 | Phase 2, separate opt-in |
| Ask the breach service about each site | The user's list of sites | Rejected |
| Look up the user's email address | The address, or a hash prefix on higher paid plans; every user needs an API key | Rejected for now |
| Run an Arca service that watches for the user | Sites or addresses, held on a server | Rejected, conflicts with ADR-0009 |
| Keep a curated Arca list of local breaches | Nothing from the vault | Possible later, needs an owner and a source for every item |

Firefox and 1Password both use the first option for site breaches. Firefox
compares each saved login's host with the breach domain and the date the password
last changed, all on the device.

### What the public list covers

Measured on 2026-12-25 from the live list:

- 1,065 items. 969 remain after the filters below, and 628 of those include
  passwords. 132 were added in the last 12 months.
- Six items are Polish sites, found by a `.pl` domain or by their description:
  Morele.net, Autocentrum.pl, CD Projekt RED, Evermotion, and two torrent
  trackers. Morele.net is the only general online shop. The most recent breach is
  from January 2021.
- For items added since 2024, the median time from breach to listing is 35 days.

Site alerts are therefore useful for international services and weak for local
ones. Pwned Passwords does not depend on the site. It already knows common Polish
passwords such as `haslo123`, seen 211,923 times. This is why phase 2 follows
phase 1 directly.

## Proposed Decision

### Phase 1: match the public list locally

When alerts are on, the running desktop app downloads
`https://haveibeenpwned.com/api/v3/breaches` at most once a day. The request is
the same for every user. It carries no identifier and the fixed user agent `Arca`.
The endpoint needs no key. It returns about 1.2 MB of JSON, 225 KB compressed, and
sends no `ETag`, so each update is a full download. The response sets a `__cf_bm`
cookie. The client must not store or return cookies, or requests could be linked.
The list is stored in the app data directory. It is public data, so the file shows
only that alerts are on.

Rust matches the list against the open vault after unlock, after a list update,
and after an entry changes. A locked vault is never matched.

An entry matches a breach when its URL host equals the breach domain or is a
subdomain of it. Skip:

- archived entries, and entries without a URL
- IP addresses and single-label hosts
- list items that are not a confirmed breach of that site: unverified,
  fabricated, spam list, malware, and stealer log items

| Finding | Rule | Tier |
| --- | --- | --- |
| `breachedPassword` | Passwords leaked, and the entry's password may be older than the breach | fix first |
| `breachedData` | Other data leaked, and the entry already existed | worth a look |
| `breachCleared` | Passwords leaked, and the current password is known to be newer | cleared |
| none | The entry was created after the breach | not shown |

One site can have several breaches. 21 domains on the list do. Group them under
one entry and lead with the most serious.

If the leaked password is also used by other entries, those entries are flagged
too. They stay flagged after the first entry gets a new password, because the old
one is still public.

### Password age

Derive the age from `ArcaRevisions`. Do not store a new field.

- The newest revision whose password differs from the current one was captured
  when the password changed. Its `captured_at` is the change time.
- If no kept revision differs, the change happened between `created_at` and the
  `updated_at` of the oldest kept revision, or of the entry when none are kept.
  A breach inside that range counts as exposed.
- Never use the entry's `updated_at` alone. Renaming an entry would clear a real
  alert.

HIBP says to use breach dates "as a guide only". Treat a password set up to 90 days
after the date as exposed, and show months rather than days.

### Boundaries

- A new crate, `packages/breach-feed`, downloads, limits, parses, and caches the
  list. It does not depend on `vault-core` or `vault-api`, so no type can carry an
  entry into it.
- `vault-core` gets a pure matching function with no I/O.
  `DesktopVaultSession` exposes it under `ApiOperation::AuditVault`.
- The webview receives the finding kind, entry id, breach title, domain, date,
  leaked data types, and account count. Its CSP does not change.
- CI fails if an HTTP crate appears in the dependency tree of `vault-core` or
  `vault-api`, or a vault crate in the tree of `breach-feed`.

### The list is untrusted input

- HTTPS to one host, no redirects, a 10 second timeout, and an 8 MB size limit.
- Cap string lengths. Show every value as plain text. Never render the HTML
  description or load the logo.
- Alerts carry no link to the breached site, so a tampered list cannot send the
  user to a phishing page.
- On any error, keep the last good list and show its date.

### Opt-in and wording

- Alerts are off by default. The switch says what is sent before it is turned on.
- While alerts are off, the audit must not suggest that breaches are being
  checked. Settings says that Arca makes no network requests.
- Say that the site was breached. Do not say that the user's account was.
- Some items are public profile data that others scraped. When no passwords were
  involved, say that data from the site was published, not that the site leaked it.
- Credit Have I Been Pwned with a visible link, as its CC BY 4.0 licence requires.
- Show alerts in the app only: after unlock, on the audit tab, and on the entry.
  System notifications could show site names on a locked screen.

### Handled alerts

A new password clears the alert. For everything else, "already handled" stores
the breach name in a new optional protected field, `ArcaBreachAcks`, on the entry.
Arca builds that do not know the field drop it on save. The alert then returns,
which is the safe direction.

### Phase 2: check passwords against known leaks

This has its own switch and runs only when the user asks. `vault-core` computes
the SHA-1 of each distinct password and hands `breach-feed` a `HashPrefix` that
can hold only five hex characters. `breach-feed` requests
`https://api.pwnedpasswords.com/range/{prefix}` with `Add-Padding: true`, in
shuffled order. `vault-core` compares the returned suffixes. Results stay in
memory until lock.

The service learns the IP address and the prefixes. One prefix fits many
passwords, but the same set of prefixes could be recognized again later. The
switch must say so. The service needs no key and has no rate limit. SHA-1 is part
of the service's protocol here and protects nothing in Arca.

## Prerequisites

1. **Persist desktop settings.** `AppState` starts from `Settings::default()` and
   nothing reads earlier choices back, so an opt-in would be lost on restart. The
   same gap already loses data: with the history limit set to 25, a restart
   returns it to 5, and the next edit of an entry drops the older revisions.
2. **Run the desktop audit in Rust.** `audit.svelte.ts` reveals every password to
   the webview to find weak and reused ones. `MobileVaultSession::audit_findings`
   already does this without returning a password. Alerts must not build on the
   current path (C1, C6).
3. **Show real password strength.** `FieldStack.svelte` calculates entropy from
   the length of the title and username, so a weak password reads as "strong".

## Threat Model and Limits

| Observer | Learns |
| --- | --- |
| Network | That this device contacts a breach service |
| Have I Been Pwned and its CDN | IP address and that Arca is in use |
| Someone reading local files | That alerts are on |
| A tampered list | Can cause false or missing alerts, cannot run code or add links |
| A compromised webview | Findings for the open vault, with no network access to send them |

- The list holds only breaches that Have I Been Pwned has loaded, usually weeks
  after they happen, and few local sites. No alert does not mean no breach. The
  interface must not imply that it does.
- Arca cannot tell whether the user's account was in a breach.
- Alerts need the app running and the vault unlocked. There is no background
  service.
- Entries without a public web address are not covered. Settings shows how many.

## Verification

- Table tests for host matching: exact, subdomain, lookalike suffix
  (`notmorele.net`), port, IP address, missing URL, internationalized names.
- Password age tests: renamed entry, trimmed history, history turned off, breach
  before creation, breach inside the unknown range, the 90 day margin.
- Feed tests: oversized body, redirect, truncated JSON, unknown fields, HTML in
  text, expired cache, offline start.
- A test that the request is identical for an empty and a full vault.
- `Debug` output of findings and `HashPrefix` contains no password or full hash.
- A packaged build makes no request while alerts are off.

## Rollout

| Step | Change | Human review |
| --- | --- | --- |
| 1 | Persist desktop settings | yes, preferences format |
| 2 | Desktop audit and password strength in Rust | yes, IPC |
| 3 | Password age and matching in `vault-core` with fixtures | yes |
| 4 | `breach-feed`, daily schedule, opt-in setting | yes, first network access |
| 5 | Alerts in the overview, audit, and entry | yes, copy |
| 6 | Phase 2 password check | yes, new crate and secret-derived data |
| 7 | `ArcaBreachAcks` | yes, persistence |

## Consequences

### Positive

- Users learn about breaches without telling anyone which sites they use.
- The network code cannot reach vault data, and CI enforces it.
- Mobile clients can reuse the matching function.

### Negative

- Arca gains its first network dependency and TLS stack.
- Site alerts will miss most breaches of local shops. Only the password check
  covers those, and only when the leaked passwords become public.
- "Local only" in the README becomes "no network requests unless you turn on
  breach alerts".

## Questions for the Maintainer

1. Is one opt-in request a day acceptable under C8 and ADR-0009?
2. Which TLS stack: the operating system's, or `rustls` with the system trust
   store? `rustls` adds a cryptography crate used only for transport.
3. Does `ArcaBreachAcks` need a new `ARCA_SEMANTICS_VERSION`, given that losing it
   only brings an alert back?
4. Is a SHA-1 crate acceptable for phase 2?

## References

- [#149](https://github.com/akei9/arca/issues/149)
- [Have I Been Pwned API](https://haveibeenpwned.com/API/v3) and
  [terms of use](https://haveibeenpwned.com/TermsOfUse)
- [Firefox `LoginBreaches.sys.mjs`](https://github.com/mozilla-firefox/firefox/blob/main/browser/components/aboutlogins/LoginBreaches.sys.mjs)
- [1Password Watchtower privacy](https://support.1password.com/watchtower-privacy/)

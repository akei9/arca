# Password generator contract

Desktop and mobile use the same generator through `vault-api`. Generation
requires the `RevealSecret` capability and returns a short-lived
`GeneratedSecret` with `password` and `entropyBits`. Clients handle the result
through the existing explicit secret action.

## Request options

| `mode` | Options | Default | Range |
| --- | --- | --- | --- |
| `random` or omitted | `length`, `uppercase`, `lowercase`, `digits`, `symbols`, `excludeAmbiguous` | 24 characters with all four character sets enabled | Length is clamped to 8–128 as before |
| `passphrase` | `wordCount` | 6 words | 4–12 words |
| `pin` | `length` | 6 digits | 4–24 digits |

Random mode guarantees at least one character from each enabled set. With
`excludeAmbiguous` enabled, it excludes `0`, `O`, `1`, `l`, and `I`. For all
modes, omitted and `null` options use the applicable defaults. Recognized
options outside the selected mode, out-of-range word or PIN lengths, and
disabling all Random character sets return `invalid_input`.

The passphrase generator draws independently and uniformly with replacement
from the [bundled EFF long wordlist](../vault-core/wordlists/README.md). It joins
whole words with one ASCII space. Words can contain a hyphen as part of the
word. A PIN uses independent uniform draws of ASCII digits `0` through `9`.
Keep the returned PIN as a string to preserve leading zeros.

`entropyBits` reports the min-entropy of the selected sampling distribution.
For `passphrase` it is `wordCount × log₂(7776)`, about 77.5 bits at six words.
For `pin` it is `length × log₂(10)`. For `random` it accounts for the required
draw from each enabled character set and the subsequent shuffle. It can be
lower than the former estimate based on length and the combined character set.

## Client updates

Existing Random requests, including numeric-only requests made with character
flags, retain their defaults and length clamping. Clients switching those
requests to `pin` should send only the desired digit length. Clients using the
former `passphrase` placeholder should send `wordCount` in place of `length`
and omit Random's character flags. Update native bindings and these call sites
together when upgrading the shared Rust revision.

Nonsecret request examples are in the contract fixtures for
[Random](tests/fixtures/generator_params.json),
[Passphrase](tests/fixtures/generator_passphrase_params.json), and
[PIN](tests/fixtures/generator_pin_params.json). The generated response keeps
its existing wire shape. App bundles that expose Passphrase should include
the linked wordlist attribution with their third-party notices.

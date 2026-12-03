use vault_core::generator::{generate_password, GeneratorConfig, RandomGeneratorConfig};

use crate::{
    ApiError, ApiOperation, ClientKind, ErrorCode, GeneratedSecret, GeneratorMode, GeneratorParams,
    SecretString,
};

/// Generates a short-lived secret for a client with the explicit reveal capability.
pub fn generate_secret(
    client: ClientKind,
    params: GeneratorParams,
) -> Result<GeneratedSecret, ApiError> {
    client
        .require_operation(ApiOperation::GenerateSecret)
        .map_err(|error| ApiError::stable(error.code))?;

    let config = generator_config(params)?;
    let generated =
        generate_password(&config).map_err(|_| ApiError::stable(ErrorCode::InvalidInput))?;
    Ok(GeneratedSecret {
        password: SecretString(generated.password),
        entropy_bits: generated.entropy_bits,
    })
}

fn generator_config(params: GeneratorParams) -> Result<GeneratorConfig, ApiError> {
    let has_character_options = [
        params.uppercase,
        params.lowercase,
        params.digits,
        params.symbols,
        params.exclude_ambiguous,
    ]
    .into_iter()
    .any(|option| option.is_some());

    match params.mode.unwrap_or(GeneratorMode::Random) {
        GeneratorMode::Random if params.word_count.is_none() => {
            let default = RandomGeneratorConfig::default();
            Ok(GeneratorConfig::Random(RandomGeneratorConfig {
                length: params.length.unwrap_or(default.length),
                uppercase: params.uppercase.unwrap_or(default.uppercase),
                lowercase: params.lowercase.unwrap_or(default.lowercase),
                digits: params.digits.unwrap_or(default.digits),
                symbols: params.symbols.unwrap_or(default.symbols),
                exclude_ambiguous: params
                    .exclude_ambiguous
                    .unwrap_or(default.exclude_ambiguous),
            }))
        }
        GeneratorMode::Passphrase if params.length.is_none() && !has_character_options => {
            Ok(GeneratorConfig::Passphrase {
                word_count: params.word_count,
            })
        }
        GeneratorMode::Pin if params.word_count.is_none() && !has_character_options => {
            Ok(GeneratorConfig::Pin {
                length: params.length,
            })
        }
        _ => Err(ApiError::stable(ErrorCode::InvalidInput)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn existing_random_requests_keep_defaults_and_length_clamping() {
        let defaults = generate_secret(ClientKind::DesktopApp, GeneratorParams::default())
            .expect("generate default password");
        let bytes = defaults.expose_secret().as_bytes();
        assert_eq!(bytes.len(), 24);
        assert!(bytes.iter().any(u8::is_ascii_uppercase));
        assert!(bytes.iter().any(u8::is_ascii_lowercase));
        assert!(bytes.iter().any(u8::is_ascii_digit));
        assert!(bytes.iter().any(|byte| !byte.is_ascii_alphanumeric()));

        let legacy_pin = generate_secret(
            ClientKind::IosApp,
            GeneratorParams {
                length: Some(4),
                uppercase: Some(false),
                lowercase: Some(false),
                digits: Some(true),
                symbols: Some(false),
                mode: Some(GeneratorMode::Random),
                ..GeneratorParams::default()
            },
        )
        .expect("generate digits through existing random mode");
        assert_eq!(legacy_pin.expose_secret().len(), 8);
        assert!(legacy_pin
            .expose_secret()
            .bytes()
            .all(|byte| byte.is_ascii_digit()));
    }

    #[test]
    fn pin_defaults_and_boundaries_use_the_requested_digit_count() {
        for (requested, expected) in [(None, 6), (Some(4), 4), (Some(24), 24)] {
            let pin = generate_secret(
                ClientKind::AndroidApp,
                GeneratorParams {
                    length: requested,
                    mode: Some(GeneratorMode::Pin),
                    ..GeneratorParams::default()
                },
            )
            .expect("generate PIN");
            assert_eq!(pin.expose_secret().len(), expected);
            assert!(pin
                .expose_secret()
                .bytes()
                .all(|byte| byte.is_ascii_digit()));
            assert!((pin.entropy_bits - expected as f64 * 10.0_f64.log2()).abs() < 1e-10);
        }
    }

    #[test]
    fn invalid_options_fail_with_the_shared_error_code() {
        for params in [
            GeneratorParams {
                word_count: Some(6),
                ..GeneratorParams::default()
            },
            GeneratorParams {
                length: Some(20),
                mode: Some(GeneratorMode::Passphrase),
                ..GeneratorParams::default()
            },
            GeneratorParams {
                symbols: Some(false),
                mode: Some(GeneratorMode::Passphrase),
                ..GeneratorParams::default()
            },
            GeneratorParams {
                mode: Some(GeneratorMode::Passphrase),
                word_count: Some(3),
                ..GeneratorParams::default()
            },
            GeneratorParams {
                exclude_ambiguous: Some(true),
                mode: Some(GeneratorMode::Pin),
                ..GeneratorParams::default()
            },
            GeneratorParams {
                mode: Some(GeneratorMode::Pin),
                word_count: Some(6),
                ..GeneratorParams::default()
            },
            GeneratorParams {
                length: Some(25),
                mode: Some(GeneratorMode::Pin),
                ..GeneratorParams::default()
            },
            GeneratorParams {
                uppercase: Some(false),
                lowercase: Some(false),
                digits: Some(false),
                symbols: Some(false),
                ..GeneratorParams::default()
            },
        ] {
            let result = generate_secret(ClientKind::DesktopApp, params);
            assert_eq!(
                result.expect_err("reject invalid options").code,
                ErrorCode::InvalidInput
            );
        }
    }

    #[test]
    fn restricted_clients_cannot_generate_secrets_in_any_mode() {
        for client in [
            ClientKind::BrowserExtension,
            ClientKind::IosAutofillExtension,
            ClientKind::AndroidAutofillService,
            ClientKind::FutureSyncServer,
        ] {
            for mode in [
                GeneratorMode::Random,
                GeneratorMode::Passphrase,
                GeneratorMode::Pin,
            ] {
                let result = generate_secret(
                    client,
                    GeneratorParams {
                        mode: Some(mode),
                        ..GeneratorParams::default()
                    },
                );
                assert_eq!(
                    result.expect_err("deny restricted client").code,
                    ErrorCode::CapabilityDenied
                );
            }
        }
    }
}

use crate::{FuncError, Value};
use ::time::{Duration, OffsetDateTime};
use rcgen::{
    BasicConstraints, Certificate, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa,
    KeyPair, KeyUsagePurpose,
};
use std::collections::HashMap;
use x509_parser::certificate::X509Certificate;
use x509_parser::prelude::FromDer;

pub fn gen_ca(args: &[Value]) -> Result<Value, FuncError> {
    let common_name = &args.first().ok_or(FuncError::ExactlyXArgs(
        "This function requires exactly 1 argument.".to_string(),
        1,
    ))?;
    let common_name = common_name.to_string();

    let days = args.get(1).ok_or(FuncError::ExactlyXArgs(
        "This function requires exactly 2 arguments.".to_string(),
        2,
    ))?;

    let days = days.to_string();

    let (ca_cert, ca_keys) = new_ca(&common_name, &days)?;

    let mut result = HashMap::new();

    result.insert("Cert".to_string(), Value::from(ca_cert.pem()));
    result.insert("Key".to_string(), Value::from(ca_keys.serialize_pem()));

    Ok(crate::Value::Map(result))
}

fn new_ca(common_name: &str, days: &str) -> anyhow::Result<(Certificate, KeyPair)> {
    let mut params =
        CertificateParams::new(Vec::default()).expect("empty subject alt name can't produce error");
    let (from, until) = validity_period(days.parse::<i64>()?, "genCA")?;
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    params
        .distinguished_name
        .push(DnType::CommonName, common_name.to_string());
    params
        .distinguished_name
        .push(DnType::OrganizationName, common_name.to_string());
    params.key_usages.push(KeyUsagePurpose::DigitalSignature);
    params.key_usages.push(KeyUsagePurpose::KeyCertSign);
    params.key_usages.push(KeyUsagePurpose::CrlSign);

    params.not_before = from;
    params.not_after = until;

    let key_pair = KeyPair::generate()?;

    Ok((params.self_signed(&key_pair)?, key_pair))
}

/// Today, and today plus `days`, refusing a span that does not fit a date.
///
/// A template names the lifetime, so it can name any number, and two separate steps
/// overflow before `OffsetDateTime`'s own range does: `Duration::days` multiplies by
/// 86 400 and panics if that leaves `i64`, and adding the result to today leaves the
/// supported year range long before. Both were unchecked -- `{{ genCA "x" 999999999 }}`
/// panicked, out of a template literal, past the `Result` these functions return.
fn validity_period(
    days: i64,
    function: &str,
) -> Result<(OffsetDateTime, OffsetDateTime), FuncError> {
    let too_long = || FuncError::InvalidValidity {
        function: function.to_owned(),
        days,
    };
    // Seconds are the unit `Duration` stores, so this constructor cannot overflow --
    // unlike `Duration::days`, which does the same multiplication and panics.
    let seconds = days.checked_mul(86_400).ok_or_else(too_long)?;
    let now = OffsetDateTime::now_utc();
    let until = now
        .checked_add(Duration::seconds(seconds))
        .ok_or_else(too_long)?;
    // `OffsetDateTime` reaches further than an X.509 date: the ASN.1 writer asserts
    // the year is within 0..=9999 and panics outside it, so a validity that lands
    // there -- `{{ genCA "x" -800000 }}` is year -164 -- has to be refused here.
    if !(0..=9999).contains(&until.year()) {
        return Err(too_long());
    }
    Ok((now, until))
}

/// Rebuilds the CA certificate as the issuer rcgen signs with, keeping its subject and
/// key identifier so that certificates verify against the original.
fn parse_ca_cert_and_rebuild(
    ca_cert_pem: &str,
    ca_key_pair: &KeyPair,
) -> Result<Certificate, FuncError> {
    let parse_error = |e: &dyn std::fmt::Display| {
        FuncError::Generic(format!("Error parsing CA certificate: {e}"))
    };
    let pem = ::pem::parse(ca_cert_pem).map_err(|e| parse_error(&e))?;
    let (_, original) = X509Certificate::from_der(pem.contents()).map_err(|e| parse_error(&e))?;

    // The key itself rather than its encoding with the algorithm, which has more than
    // one spelling.
    if ca_key_pair.public_key_raw() != original.public_key().subject_public_key.data.as_ref() {
        return Err(FuncError::Generic(
            "genSignedCert: the CA key does not belong to the CA certificate".to_string(),
        ));
    }

    let rebuilt = CertificateParams::from_ca_cert_der(&pem.contents().into())
        .map_err(|e| parse_error(&e))?
        .self_signed(ca_key_pair)
        .map_err(|e| FuncError::Generic(format!("Error rebuilding CA certificate: {}", e)))?;

    // rcgen holds one value per attribute type, so a name repeating one (two `DC`, say)
    // would come out shortened and the signed certificate would not chain to its CA.
    let (_, reparsed) = X509Certificate::from_der(rebuilt.der()).map_err(|e| parse_error(&e))?;
    if reparsed.subject().as_raw() != original.subject().as_raw() {
        return Err(FuncError::Generic(
            "genSignedCert: the subject of this CA certificate cannot be reproduced as an \
             issuer name (it repeats an attribute or uses an unsupported form)"
                .to_string(),
        ));
    }

    Ok(rebuilt)
}

/// Reads a private key in any form Sprig writes or takes one in that can sign here:
/// PKCS#8, PKCS#1 (`RSA PRIVATE KEY`, what Sprig's `genCA` writes) or SEC1
/// (`EC PRIVATE KEY`).
fn read_private_key(key_pem: &str) -> Result<KeyPair, FuncError> {
    let error = |e: &dyn std::fmt::Display| {
        FuncError::Generic(format!("Error reading the CA private key: {e}"))
    };
    let pem = ::pem::parse(key_pem).map_err(|e| error(&e))?;
    let pkcs8 = match pem.tag() {
        "RSA PRIVATE KEY" => pkcs8(RSA_ENCRYPTION, &der(NULL, &[]), pem.contents()),
        "EC PRIVATE KEY" => ec_to_pkcs8(pem.contents())
            .ok_or_else(|| error(&"not an EC key that names its curve"))?,
        _ => return KeyPair::from_pem(key_pem).map_err(|e| error(&e)),
    };
    KeyPair::try_from(pkcs8).map_err(|e| error(&e))
}

const INTEGER: u8 = 0x02;
const OCTET_STRING: u8 = 0x04;
const NULL: u8 = 0x05;
const OBJECT_IDENTIFIER: u8 = 0x06;
const SEQUENCE: u8 = 0x30;
const CONTEXT_0: u8 = 0xa0;
const CONTEXT_1: u8 = 0xa1;
/// 1.2.840.113549.1.1.1
const RSA_ENCRYPTION: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01];
/// 1.2.840.10045.2.1
const EC_PUBLIC_KEY: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01];

/// A DER element.
fn der(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut element = vec![tag];
    if content.len() < 0x80 {
        element.push(content.len() as u8);
    } else {
        let length = content.len().to_be_bytes();
        let skipped = length.iter().take_while(|byte| **byte == 0).count();
        element.push(0x80 | (length.len() - skipped) as u8);
        element.extend_from_slice(&length[skipped..]);
    }
    element.extend_from_slice(content);
    element
}

/// The first DER element: its tag, its content and what follows it.
fn read_der(input: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let (&tag, rest) = input.split_first()?;
    let (&first, mut rest) = rest.split_first()?;
    let mut length = usize::from(first);
    if first >= 0x80 {
        let (bytes, after) = rest.split_at_checked(usize::from(first & 0x7f))?;
        length = bytes.iter().try_fold(0_usize, |length, byte| {
            length.checked_mul(256)?.checked_add(usize::from(*byte))
        })?;
        rest = after;
    }
    let (content, rest) = rest.split_at_checked(length)?;
    Some((tag, content, rest))
}

/// PKCS#8's `PrivateKeyInfo` around a key of the named algorithm.
fn pkcs8(algorithm: &[u8], parameters: &[u8], key: &[u8]) -> Vec<u8> {
    let mut identifier = der(OBJECT_IDENTIFIER, algorithm);
    identifier.extend_from_slice(parameters);
    let mut info = der(INTEGER, &[0]);
    info.extend(der(SEQUENCE, &identifier));
    info.extend(der(OCTET_STRING, key));
    der(SEQUENCE, &info)
}

/// A SEC1 `ECPrivateKey` names its curve inside; PKCS#8 wants it next to the algorithm
/// and `ring` accepts it nowhere else.
fn ec_to_pkcs8(sec1: &[u8]) -> Option<Vec<u8>> {
    let (SEQUENCE, mut fields, _) = read_der(sec1)? else {
        return None;
    };
    let mut curve = None;
    let mut kept = Vec::new();
    while !fields.is_empty() {
        let (tag, content, rest) = read_der(fields)?;
        match tag {
            CONTEXT_0 => curve = Some(content),
            INTEGER | OCTET_STRING | CONTEXT_1 => kept.extend(der(tag, content)),
            _ => return None,
        }
        fields = rest;
    }
    // `curve` is already a whole object identifier element.
    Some(pkcs8(EC_PUBLIC_KEY, curve?, &der(SEQUENCE, &kept)))
}

/// What Sprig puts into every certificate that is not a CA's.
fn use_as_leaf(params: &mut CertificateParams) {
    params.is_ca = IsCa::ExplicitNoCa;
    params.key_usages = vec![
        KeyUsagePurpose::DigitalSignature,
        KeyUsagePurpose::KeyEncipherment,
    ];
    params.extended_key_usages = vec![
        ExtendedKeyUsagePurpose::ServerAuth,
        ExtendedKeyUsagePurpose::ClientAuth,
    ];
}

pub fn gen_signed_cert(args: &[Value]) -> Result<Value, FuncError> {
    let common_name = &args.first().ok_or(FuncError::ExactlyXArgs(
        "This function requires exactly 5 arguments.".to_string(),
        5,
    ))?;
    let common_name = common_name.to_string();

    let ip_list = &args.get(1).ok_or(FuncError::ExactlyXArgs(
        "This function requires exactly 5 arguments.".to_string(),
        5,
    ))?;

    let ip_list = match ip_list {
        Value::Array(ips) => {
            let ips = ips.iter().map(|v| v.to_string()).collect::<Vec<String>>();
            Some(ips)
        }
        _ => None,
    };

    let dns_names = &args.get(2).ok_or(FuncError::ExactlyXArgs(
        "This function requires exactly 5 arguments.".to_string(),
        5,
    ))?;

    let dns_names = match dns_names {
        Value::Array(dns_names) => {
            let dns_names = dns_names
                .iter()
                .map(|v| v.to_string())
                .collect::<Vec<String>>();
            Some(dns_names)
        }
        _ => None,
    };

    // concatenate the ips and dns_names into a string vec
    let alt_names = match (ip_list, dns_names) {
        (Some(ips), Some(mut dns_names)) => {
            let mut alt_names = ips;
            alt_names.append(&mut dns_names);
            alt_names
        }
        (Some(ips), None) => ips,
        (None, Some(dns_names)) => dns_names,
        (None, None) => vec![],
    };

    let days = &args.get(3).ok_or(FuncError::ExactlyXArgs(
        "This function requires exactly 5 arguments.".to_string(),
        5,
    ))?;

    let days = days.to_string();

    let days = days
        .parse::<u32>()
        .map_err(|_| FuncError::Generic("Invalid number".to_string()))?;

    let ca = &args.get(4).ok_or(FuncError::ExactlyXArgs(
        "This function requires exactly 5 arguments.".to_string(),
        5,
    ))?;

    let (ca_cert_pem, ca_key_pair_pem) = match ca {
        Value::Map(ca) | Value::Object(ca) => {
            let cert = ca
                .get("Cert")
                .ok_or(FuncError::Generic("No cert found".to_string()))?;
            let key = ca
                .get("Key")
                .ok_or(FuncError::Generic("No key found".to_string()))?;

            let cert = cert.to_string();
            let key = key.to_string();

            (cert, key)
        }
        _ => return Err(FuncError::Generic("Invalid CA".to_string())),
    };

    let mut own_cert_params: CertificateParams = rcgen::CertificateParams::new(alt_names)
        .map_err(|e| FuncError::Generic(format!("Error generating certificate params: {}", e)))?;

    (own_cert_params.not_before, own_cert_params.not_after) =
        validity_period(days.into(), "genSignedCert")?;
    own_cert_params
        .distinguished_name
        .push(DnType::CommonName, common_name.clone());
    own_cert_params.use_authority_key_identifier_extension = true;
    use_as_leaf(&mut own_cert_params);

    let ca_key_pair = read_private_key(&ca_key_pair_pem)?;

    // Parse the CA certificate PEM to extract information
    let ca_cert = parse_ca_cert_and_rebuild(&ca_cert_pem, &ca_key_pair)?;

    let own_key_pair = rcgen::KeyPair::generate()
        .map_err(|e| FuncError::Generic(format!("Error generating key pair: {}", e)))?;

    let cert = own_cert_params
        .signed_by(&own_key_pair, &ca_cert, &ca_key_pair)
        .map_err(|e| FuncError::Generic(format!("Error generating certificate: {}", e)))?;

    let mut result = HashMap::new();

    result.insert("Cert".to_string(), Value::from(cert.pem()));
    result.insert("Key".to_string(), Value::from(own_key_pair.serialize_pem()));

    Ok(crate::Value::Map(result))
}

pub fn gen_self_signed_cert(args: &[Value]) -> Result<Value, FuncError> {
    let common_name = &args.first().ok_or(FuncError::ExactlyXArgs(
        "This function requires exactly 4 arguments.".to_string(),
        4,
    ))?;

    let common_name = common_name.to_string();

    let ips = &args.get(1).unwrap_or(&Value::Nil);

    let ips = match ips {
        Value::Array(ips) => {
            let ips = ips.iter().map(|v| v.to_string()).collect::<Vec<String>>();
            Some(ips)
        }
        _ => None,
    };

    let dns_names = &args.get(2).unwrap_or(&Value::Nil);

    let dns_names = match dns_names {
        Value::Array(dns_names) => {
            let dns_names = dns_names
                .iter()
                .map(|v| v.to_string())
                .collect::<Vec<String>>();
            Some(dns_names)
        }
        _ => None,
    };

    // concatenate the ips and dns_names into a string vec
    let alt_names = match (ips, dns_names) {
        (Some(ips), Some(mut dns_names)) => {
            let mut alt_names = ips;
            alt_names.append(&mut dns_names);
            alt_names
        }
        (Some(ips), None) => ips,
        (None, Some(dns_names)) => dns_names,
        (None, None) => vec![],
    };

    let days = &args.get(3).ok_or(FuncError::ExactlyXArgs(
        "This function requires exactly 4 arguments.".to_string(),
        4,
    ))?;

    let days = days.to_string();

    let days = days
        .parse::<u32>()
        .map_err(|_| FuncError::Generic("Invalid number".to_string()))?;

    let mut cert_params: CertificateParams = rcgen::CertificateParams::new(alt_names)
        .map_err(|e| FuncError::Generic(format!("Error generating certificate params: {}", e)))?;

    (cert_params.not_before, cert_params.not_after) =
        validity_period(days.into(), "genSelfSignedCert")?;

    cert_params
        .distinguished_name
        .push(DnType::CommonName, common_name.clone());

    cert_params.use_authority_key_identifier_extension = true;

    use_as_leaf(&mut cert_params);

    let key_pair = rcgen::KeyPair::generate()
        .map_err(|e| FuncError::Generic(format!("Error generating key pair: {}", e)))?;

    let cert = cert_params
        .self_signed(&key_pair)
        .map_err(|e| FuncError::Generic(format!("Error generating certificate: {}", e)))?;

    let cert = cert.pem();

    let key = key_pair.serialize_pem();

    let mut result = HashMap::new();

    result.insert("Cert".to_string(), Value::from(cert));
    result.insert("Key".to_string(), Value::from(key));

    Ok(crate::Value::Map(result))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_gen_self_signed_cert() {
        let result = gen_self_signed_cert(&[
            Value::String("foo.com".to_string()),
            Value::Array(vec![
                Value::String("10.0.0.1".to_string()),
                Value::String("10.0.0.2".to_string()),
            ]),
            Value::Array(vec![
                Value::String("bar.com".to_string()),
                Value::String("bat.com".to_string()),
            ]),
            Value::from(365),
        ])
        .unwrap();

        match result {
            Value::Map(map) => {
                let cert = map.get("Cert").unwrap().to_string();
                let key = map.get("Key").unwrap().to_string();
                assert!(cert.starts_with("-----BEGIN CERTIFICATE-----"));
                assert!(key.starts_with("-----BEGIN PRIVATE KEY-----"));
            }
            _ => panic!("Expected a map"),
        }
    }

    #[test]
    fn test_gen_ca() {
        let result = gen_ca(&[Value::String("foo.com".to_string()), Value::from(365)]).unwrap();

        match result {
            Value::Map(map) => {
                let cert = map.get("Cert").unwrap().to_string();
                let key = map.get("Key").unwrap().to_string();
                assert!(cert.starts_with("-----BEGIN CERTIFICATE-----"));
                assert!(key.starts_with("-----BEGIN PRIVATE KEY-----"));
            }
            _ => panic!("Expected a map"),
        }
    }

    #[test]
    fn test_gen_signed_cert() {
        // First generate a CA
        let ca = gen_ca(&[Value::String("test-ca".to_string()), Value::from(365)]).unwrap();

        // Then generate a signed cert
        let result = gen_signed_cert(&[
            Value::String("test.com".to_string()),
            Value::Array(vec![Value::String("127.0.0.1".to_string())]),
            Value::Array(vec![Value::String("test.com".to_string())]),
            Value::from(365),
            ca,
        ])
        .unwrap();

        match result {
            Value::Map(map) => {
                let cert = map.get("Cert").unwrap().to_string();
                let key = map.get("Key").unwrap().to_string();
                assert!(cert.starts_with("-----BEGIN CERTIFICATE-----"));
                assert!(key.starts_with("-----BEGIN PRIVATE KEY-----"));
            }
            _ => panic!("Expected a map"),
        }
    }
}

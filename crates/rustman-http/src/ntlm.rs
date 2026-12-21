//! `NTLMv2` authentication (MS-NLMP): build the Type 1 negotiate message,
//! parse the server's Type 2 challenge, and answer with a Type 3 message.

use base64::{Engine as _, engine::general_purpose};
use reqwest::header::{HeaderMap, WWW_AUTHENTICATE};

use crate::hash::{hmac_md5, md4};

const SIGNATURE: &[u8; 8] = b"NTLMSSP\0";

const FLAG_NEGOTIATE_UNICODE: u32 = 0x0000_0001;
const FLAG_NEGOTIATE_OEM: u32 = 0x0000_0002;
const FLAG_REQUEST_TARGET: u32 = 0x0000_0004;
const FLAG_NEGOTIATE_NTLM: u32 = 0x0000_0200;
const FLAG_NEGOTIATE_ALWAYS_SIGN: u32 = 0x0000_8000;
const FLAG_NEGOTIATE_EXTENDED_SESSION_SECURITY: u32 = 0x0008_0000;
const FLAG_NEGOTIATE_TARGET_INFO: u32 = 0x0080_0000;

const TYPE1_FLAGS: u32 = FLAG_NEGOTIATE_UNICODE
    | FLAG_NEGOTIATE_OEM
    | FLAG_REQUEST_TARGET
    | FLAG_NEGOTIATE_NTLM
    | FLAG_NEGOTIATE_EXTENDED_SESSION_SECURITY
    | FLAG_NEGOTIATE_ALWAYS_SIGN;

/// An NTLM scheme offered in a response's `WWW-Authenticate` headers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Challenge {
    /// `WWW-Authenticate: NTLM` — answer with a Type 1 message.
    Negotiate,
    /// `WWW-Authenticate: NTLM <base64>` — the server's Type 2 challenge.
    Type2(Vec<u8>),
}

/// The first NTLM scheme among the response's `WWW-Authenticate` headers, or
/// `None` when the server offered no NTLM.
pub(crate) fn challenge(headers: &HeaderMap) -> Result<Option<Challenge>, String> {
    let mut negotiate = false;
    for value in headers.get_all(WWW_AUTHENTICATE) {
        let text = value
            .to_str()
            .map_err(|_| "invalid WWW-Authenticate header".to_owned())?;
        for segment in text.split(',') {
            let mut words = segment.split_whitespace();
            let Some(scheme) = words.next() else {
                continue;
            };
            if !scheme.eq_ignore_ascii_case("ntlm") {
                continue;
            }
            let Some(token) = words.next() else {
                negotiate = true;
                continue;
            };
            let bytes = general_purpose::STANDARD
                .decode(token)
                .or_else(|_| general_purpose::STANDARD_NO_PAD.decode(token))
                .map_err(|_| "invalid base64 in NTLM challenge".to_owned())?;
            return Ok(Some(Challenge::Type2(bytes)));
        }
    }
    Ok(negotiate.then_some(Challenge::Negotiate))
}

/// The Type 1 negotiate message. It advertises `NTLMv2` (extended session
/// security); the domain and workstation buffers are left empty, as curl
/// does.
pub(crate) fn type1_message() -> Vec<u8> {
    let mut message = Vec::with_capacity(32);
    message.extend_from_slice(SIGNATURE);
    message.extend_from_slice(&1u32.to_le_bytes());
    message.extend_from_slice(&TYPE1_FLAGS.to_le_bytes());
    message.extend_from_slice(&[0u8; 16]);
    message
}

#[derive(Debug)]
struct Type2<'a> {
    flags: u32,
    server_challenge: [u8; 8],
    target_info: &'a [u8],
}

fn le_u32(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

fn parse_type2(bytes: &[u8]) -> Result<Type2<'_>, String> {
    if bytes.len() < 32 || &bytes[..8] != SIGNATURE {
        return Err("server sent a malformed NTLM Type 2 challenge".to_owned());
    }
    let message_type = le_u32(bytes, 8);
    if message_type != 2 {
        return Err(format!(
            "expected an NTLM Type 2 challenge, got message type {message_type}"
        ));
    }
    let flags = le_u32(bytes, 20);
    if flags & FLAG_NEGOTIATE_EXTENDED_SESSION_SECURITY == 0 {
        return Err(
            "the server doesn't support NTLMv2 (extended session security); NTLMv1 isn't supported"
                .to_owned(),
        );
    }
    let mut server_challenge = [0u8; 8];
    server_challenge.copy_from_slice(&bytes[24..32]);
    let target_info = if flags & FLAG_NEGOTIATE_TARGET_INFO != 0 {
        if bytes.len() < 48 {
            return Err("server sent a truncated NTLM Type 2 challenge".to_owned());
        }
        let length = u16::from_le_bytes([bytes[40], bytes[41]]) as usize;
        let offset = le_u32(bytes, 44) as usize;
        let end = offset
            .checked_add(length)
            .ok_or_else(|| "server sent a malformed NTLM Type 2 challenge".to_owned())?;
        if end > bytes.len() {
            return Err("server's NTLM Type 2 target info is out of bounds".to_owned());
        }
        &bytes[offset..end]
    } else {
        &[]
    };
    Ok(Type2 {
        flags,
        server_challenge,
        target_info,
    })
}

fn utf16le(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len() * 2);
    for unit in text.encode_utf16() {
        out.extend_from_slice(&unit.to_le_bytes());
    }
    out
}

fn random_bytes_8() -> [u8; 8] {
    let a = uuid::Uuid::new_v4().into_bytes();
    let b = uuid::Uuid::new_v4().into_bytes();
    [a[0], a[1], a[2], a[3], b[0], b[1], b[2], b[3]]
}

fn filetime_now() -> u64 {
    const EPOCH_DIFF_SECS: u64 = 11_644_473_600;
    let unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    (unix.as_secs() + EPOCH_DIFF_SECS) * 10_000_000 + u64::from(unix.subsec_nanos()) / 100
}

/// `username` may arrive as `DOMAIN\user`; otherwise `domain` is the one
/// configured on the auth settings.
fn split_identity<'a>(username: &'a str, domain: &'a str) -> (&'a str, &'a str) {
    if let Some((prefix, user)) = username
        .split_once('\\')
        .or_else(|| username.split_once('/'))
    {
        let domain = if domain.is_empty() { prefix } else { domain };
        (user, domain)
    } else {
        (username, domain)
    }
}

fn field_bytes(text: &str, unicode: bool) -> Vec<u8> {
    if unicode {
        utf16le(text)
    } else {
        text.as_bytes().to_vec()
    }
}

fn push_sec_buffer(out: &mut Vec<u8>, length: usize, offset: usize) -> Result<(), String> {
    let length = u16::try_from(length).map_err(|_| "NTLM field is too long".to_owned())?;
    let offset = u32::try_from(offset).map_err(|_| "NTLM message is too long".to_owned())?;
    out.extend_from_slice(&length.to_le_bytes());
    out.extend_from_slice(&length.to_le_bytes());
    out.extend_from_slice(&offset.to_le_bytes());
    Ok(())
}

/// Builds the Type 3 authenticate message answering `type2`.
pub(crate) fn type3_message(
    type2: &[u8],
    username: &str,
    password: &str,
    domain: &str,
) -> Result<Vec<u8>, String> {
    let parsed = parse_type2(type2)?;
    type3_message_with(
        &parsed,
        username,
        password,
        domain,
        filetime_now(),
        random_bytes_8(),
    )
}

fn type3_message_with(
    type2: &Type2<'_>,
    username: &str,
    password: &str,
    domain: &str,
    timestamp: u64,
    client_challenge: [u8; 8],
) -> Result<Vec<u8>, String> {
    let (user, domain) = split_identity(username, domain);

    let nt_hash = md4(&utf16le(password));
    let mut identity = utf16le(&user.to_uppercase());
    identity.extend_from_slice(&utf16le(domain));
    let ntlmv2_hash = hmac_md5(&nt_hash, &identity);

    let mut lm_input = Vec::with_capacity(16);
    lm_input.extend_from_slice(&type2.server_challenge);
    lm_input.extend_from_slice(&client_challenge);
    let mut lm_response = Vec::with_capacity(24);
    lm_response.extend_from_slice(&hmac_md5(&ntlmv2_hash, &lm_input));
    lm_response.extend_from_slice(&client_challenge);

    let mut blob = Vec::with_capacity(32 + type2.target_info.len());
    blob.extend_from_slice(&[0x01, 0x01, 0x00, 0x00]);
    blob.extend_from_slice(&[0u8; 4]);
    blob.extend_from_slice(&timestamp.to_le_bytes());
    blob.extend_from_slice(&client_challenge);
    blob.extend_from_slice(&[0u8; 4]);
    blob.extend_from_slice(type2.target_info);
    blob.extend_from_slice(&[0u8; 4]);

    let mut nt_input = Vec::with_capacity(8 + blob.len());
    nt_input.extend_from_slice(&type2.server_challenge);
    nt_input.extend_from_slice(&blob);
    let mut nt_response = Vec::with_capacity(16 + blob.len());
    nt_response.extend_from_slice(&hmac_md5(&ntlmv2_hash, &nt_input));
    nt_response.extend_from_slice(&blob);

    let unicode = type2.flags & FLAG_NEGOTIATE_UNICODE != 0;
    let domain_field = field_bytes(domain, unicode);
    let user_field = field_bytes(user, unicode);
    let workstation_field = field_bytes("WORKSTATION", unicode);

    let lm_offset = 64usize;
    let nt_offset = lm_offset + lm_response.len();
    let domain_offset = nt_offset + nt_response.len();
    let user_offset = domain_offset + domain_field.len();
    let workstation_offset = user_offset + user_field.len();
    let total = workstation_offset + workstation_field.len();

    let mut message = Vec::with_capacity(total);
    message.extend_from_slice(SIGNATURE);
    message.extend_from_slice(&3u32.to_le_bytes());
    push_sec_buffer(&mut message, lm_response.len(), lm_offset)?;
    push_sec_buffer(&mut message, nt_response.len(), nt_offset)?;
    push_sec_buffer(&mut message, domain_field.len(), domain_offset)?;
    push_sec_buffer(&mut message, user_field.len(), user_offset)?;
    push_sec_buffer(&mut message, workstation_field.len(), workstation_offset)?;
    message.extend_from_slice(&[0u8; 8]);
    message.extend_from_slice(&type2.flags.to_le_bytes());
    debug_assert_eq!(message.len(), 64);
    message.extend_from_slice(&lm_response);
    message.extend_from_slice(&nt_response);
    message.extend_from_slice(&domain_field);
    message.extend_from_slice(&user_field);
    message.extend_from_slice(&workstation_field);
    Ok(message)
}

#[cfg(test)]
mod tests {
    use reqwest::header::HeaderValue;

    use super::*;

    fn type2(flags: u32, server_challenge: [u8; 8], target_info: &[u8]) -> Vec<u8> {
        let info_offset = 48u32;
        let mut message = Vec::new();
        message.extend_from_slice(SIGNATURE);
        message.extend_from_slice(&2u32.to_le_bytes());
        // Empty target name security buffer.
        message.extend_from_slice(&[0u8; 8]);
        message.extend_from_slice(&flags.to_le_bytes());
        message.extend_from_slice(&server_challenge);
        message.extend_from_slice(&[0u8; 8]); // context
        message.extend_from_slice(&u16::try_from(target_info.len()).unwrap().to_le_bytes());
        message.extend_from_slice(&u16::try_from(target_info.len()).unwrap().to_le_bytes());
        message.extend_from_slice(&info_offset.to_le_bytes());
        message.extend_from_slice(target_info);
        message
    }

    fn header_map(values: &[&str]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for value in values {
            map.append(WWW_AUTHENTICATE, HeaderValue::from_str(value).unwrap());
        }
        map
    }

    fn sec_buffer(message: &[u8], field: usize) -> (usize, usize) {
        let at = 12 + field * 8;
        let len = u16::from_le_bytes([message[at], message[at + 1]]) as usize;
        let offset = le_u32(message, at + 4) as usize;
        (len, offset)
    }

    fn decode_utf16le(bytes: &[u8]) -> String {
        let units: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u16::from_le_bytes(*pair))
            .collect();
        String::from_utf16(&units).unwrap()
    }

    #[test]
    fn type1_has_the_expected_header() {
        let message = type1_message();
        assert_eq!(message.len(), 32);
        assert_eq!(&message[..8], SIGNATURE);
        assert_eq!(le_u32(&message, 8), 1);
        assert_eq!(le_u32(&message, 12), 0x0008_8207);
        assert_eq!(le_u32(&message, 12), TYPE1_FLAGS);
        assert_eq!(&message[16..], &[0u8; 16]);
    }

    #[test]
    fn parses_ntlm_offers_and_type2_tokens() {
        assert_eq!(
            challenge(&header_map(&["Negotiate, NTLM"])).unwrap(),
            Some(Challenge::Negotiate)
        );
        assert_eq!(
            challenge(&header_map(&["NTLM"])).unwrap(),
            Some(Challenge::Negotiate)
        );
        let token = general_purpose::STANDARD.encode(b"raw type 2");
        let expected = Challenge::Type2(b"raw type 2".to_vec());
        assert_eq!(
            challenge(&header_map(&["Negotiate", &format!("ntlm {token}")])).unwrap(),
            Some(expected)
        );
        assert_eq!(
            challenge(&header_map(&["Basic realm=\"x\""])).unwrap(),
            None
        );
        assert!(challenge(&header_map(&["NTLM !!!"])).is_err());
    }

    #[test]
    fn rejects_malformed_type2_messages() {
        let valid = type2(
            FLAG_NEGOTIATE_UNICODE | FLAG_NEGOTIATE_EXTENDED_SESSION_SECURITY,
            [1; 8],
            &[],
        );
        assert!(parse_type2(&valid).is_ok());
        assert!(parse_type2(&valid[..20]).is_err());
        assert!(parse_type2(&[0u8; 32]).is_err());
        let mut wrong_type = valid.clone();
        wrong_type[8] = 1;
        assert!(parse_type2(&wrong_type).is_err());
        let no_v2 = type2(FLAG_NEGOTIATE_UNICODE, [1; 8], &[]);
        assert!(parse_type2(&no_v2).unwrap_err().contains("NTLMv1"));
        let bad_info = type2(
            FLAG_NEGOTIATE_UNICODE
                | FLAG_NEGOTIATE_EXTENDED_SESSION_SECURITY
                | FLAG_NEGOTIATE_TARGET_INFO,
            [1; 8],
            b"info",
        );
        let mut out_of_bounds = bad_info.clone();
        out_of_bounds[44..48].copy_from_slice(&100u32.to_le_bytes());
        assert!(parse_type2(&out_of_bounds).is_err());
    }

    #[test]
    fn type2_keeps_target_info_when_advertised() {
        let info = b"\x02\x00\x04\x00ABCD\x00\x00\x00\x00";
        let bytes = type2(
            FLAG_NEGOTIATE_UNICODE
                | FLAG_NEGOTIATE_EXTENDED_SESSION_SECURITY
                | FLAG_NEGOTIATE_TARGET_INFO,
            [1; 8],
            info,
        );
        let parsed = parse_type2(&bytes).unwrap();
        assert_eq!(parsed.target_info, info);
        assert_eq!(parsed.server_challenge, [1; 8]);
    }

    #[test]
    fn nt_hash_matches_the_known_password_vector() {
        let hash = md4(&utf16le("Password"));
        let hex: String = hash.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(hex, "a4f49c406510bdcab6824ee7c30fd852");
    }

    #[test]
    fn type3_carries_ntlmv2_responses_and_identity() {
        let info = b"\x02\x00\x04\x00ABCD\x00\x00\x00\x00";
        let bytes = type2(
            FLAG_NEGOTIATE_UNICODE
                | FLAG_NEGOTIATE_EXTENDED_SESSION_SECURITY
                | FLAG_NEGOTIATE_TARGET_INFO,
            [0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef],
            info,
        );
        let parsed = parse_type2(&bytes).unwrap();
        let client_challenge = [0xaa, 0xbb, 0xcc, 0xdd, 0x11, 0x22, 0x33, 0x44];
        let timestamp = 0x0123_4567_89ab_cdefu64;
        let message = type3_message_with(
            &parsed,
            "CORP\\User",
            "Password",
            "",
            timestamp,
            client_challenge,
        )
        .unwrap();
        assert_eq!(&message[..8], SIGNATURE);
        assert_eq!(le_u32(&message, 8), 3);
        assert_eq!(le_u32(&message, 60), parsed.flags);

        let (lm_len, lm_off) = sec_buffer(&message, 0);
        let (nt_len, nt_off) = sec_buffer(&message, 1);
        let (domain_len, domain_off) = sec_buffer(&message, 2);
        let (user_len, user_off) = sec_buffer(&message, 3);
        let (workstation_len, workstation_off) = sec_buffer(&message, 4);
        assert_eq!(lm_len, 24);
        assert_eq!(nt_len, 16 + 32 + info.len());
        assert_eq!(&message[lm_off..lm_off + 24], {
            let mut expected = Vec::new();
            expected.extend_from_slice(&lm_input_hmac());
            expected.extend_from_slice(&client_challenge);
            expected
        });
        assert_eq!(
            decode_utf16le(&message[domain_off..domain_off + domain_len]),
            "CORP"
        );
        assert_eq!(
            decode_utf16le(&message[user_off..user_off + user_len]),
            "User"
        );
        assert_eq!(
            decode_utf16le(&message[workstation_off..workstation_off + workstation_len]),
            "WORKSTATION"
        );

        let nt = &message[nt_off..nt_off + nt_len];
        let blob = &nt[16..];
        assert_eq!(&blob[..8], &[0x01, 0x01, 0x00, 0x00, 0, 0, 0, 0]);
        assert_eq!(&blob[8..16], &timestamp.to_le_bytes());
        assert_eq!(&blob[16..24], &client_challenge);
        assert_eq!(&blob[24..28], &[0u8; 4]);
        assert_eq!(&blob[28..28 + info.len()], info);
        assert_eq!(&blob[28 + info.len()..], &[0u8; 4]);

        let mut identity = utf16le("USER");
        identity.extend_from_slice(&utf16le("CORP"));
        let ntlmv2_hash = hmac_md5(&md4(&utf16le("Password")), &identity);
        let mut input = vec![0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef];
        input.extend_from_slice(blob);
        assert_eq!(&nt[..16], &hmac_md5(&ntlmv2_hash, &input));
        // Checked against an independent Python HMAC-MD5 implementation.
        assert_eq!(
            nt.iter().map(|b| format!("{b:02x}")).collect::<String>(),
            "cb266839ced389bf48de1cddd2ee44d2\
             0101000000000000efcdab8967452301\
             aabbccdd1122334400000000\
             020004004142434400000000\
             00000000"
        );
        assert_eq!(
            message[lm_off..lm_off + 24]
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>(),
            "fa3a8e3f233e0314c430c91db4774cca\
             aabbccdd11223344"
        );
    }

    fn lm_input_hmac() -> [u8; 16] {
        let mut identity = utf16le("USER");
        identity.extend_from_slice(&utf16le("CORP"));
        let ntlmv2_hash = hmac_md5(&md4(&utf16le("Password")), &identity);
        let mut input = vec![0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef];
        input.extend_from_slice(&[0xaa, 0xbb, 0xcc, 0xdd, 0x11, 0x22, 0x33, 0x44]);
        hmac_md5(&ntlmv2_hash, &input)
    }

    #[test]
    fn explicit_domain_wins_over_username_prefix() {
        assert_eq!(split_identity("User", "Domain"), ("User", "Domain"));
        assert_eq!(split_identity("Domain\\User", ""), ("User", "Domain"));
        assert_eq!(split_identity("Domain/User", ""), ("User", "Domain"));
        assert_eq!(split_identity("Other\\User", "Domain"), ("User", "Domain"));
    }

    #[test]
    fn oem_strings_are_sent_when_unicode_is_not_negotiated() {
        let bytes = type2(FLAG_NEGOTIATE_EXTENDED_SESSION_SECURITY, [7; 8], &[]);
        let parsed = parse_type2(&bytes).unwrap();
        let message = type3_message_with(&parsed, "alice", "pw", "corp", 0, [0; 8]).unwrap();
        let (domain_len, domain_off) = sec_buffer(&message, 2);
        let (user_len, user_off) = sec_buffer(&message, 3);
        assert_eq!(&message[domain_off..domain_off + domain_len], b"corp");
        assert_eq!(&message[user_off..user_off + user_len], b"alice");
    }
}

//! Credentials are bound to their audience and tenant at every wire endpoint.
use anyhow::{Context, Result, ensure};
use base64::{
    Engine as _,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD as B64},
};
use brokkr_engine::queue::Credential;
use serde_json::{Value, json};

pub fn mint(
    key: &[u8],
    kind: &str,
    org: &str,
    iat: i64,
    ttl: i64,
    mut claims: Value,
) -> Result<String> {
    claims["aud"] = json!(kind);
    claims["org"] = json!(org);
    claims["iat"] = json!(iat);
    claims["exp"] = json!(iat + ttl);
    let header = B64.encode(br#"{"alg":"HS256","typ":"JWT"}"#);
    let signed = format!("{header}.{}", B64.encode(serde_json::to_vec(&claims)?));
    let mac = brando_crypto::hmac_sha256(key, signed.as_bytes());
    Ok(format!("{signed}.{}", B64.encode(mac)))
}

pub fn verify(key: &[u8], token: &str, kind: &str, now: i64) -> Result<Value> {
    let (signed, sig) = token.rsplit_once('.').context("invalid credential")?;
    ensure!(
        brando_crypto::constant_time_eq(
            &B64.decode(sig)?,
            &brando_crypto::hmac_sha256(key, signed.as_bytes())
        ),
        "invalid credential"
    );
    let (_, payload) = signed.split_once('.').context("invalid credential")?;
    let claims: Value = serde_json::from_slice(&B64.decode(payload)?)?;
    ensure!(
        claims["aud"] == kind && claims["exp"].as_i64().is_some_and(|exp| exp > now),
        "invalid credential"
    );
    Ok(claims)
}

pub fn assertion_issuer(jwt: &str) -> Result<String> {
    let payload = jwt.split('.').nth(1).context("missing assertion")?;
    let v: Value = serde_json::from_slice(&B64.decode(payload)?)?;
    Ok(v["iss"].as_str().context("missing issuer")?.into())
}
pub fn assertion(jwt: &str, cred: &Credential, client: &str, url: &str, now: i64) -> Result<()> {
    let (input, sig) = jwt.rsplit_once('.').context("invalid assertion")?;
    let (header, payload) = input.split_once('.').context("invalid assertion")?;
    let h: Value = serde_json::from_slice(&B64.decode(header)?)?;
    ensure!(h["alg"] == "PS256", "unexpected algorithm");
    let key = aws_lc_rs::signature::RsaPublicKeyComponents {
        n: STANDARD.decode(&cred.modulus)?,
        e: STANDARD.decode(&cred.exponent)?,
    };
    key.verify(
        &aws_lc_rs::signature::RSA_PSS_2048_8192_SHA256,
        input.as_bytes(),
        &B64.decode(sig)?,
    )
    .map_err(|_| anyhow::anyhow!("invalid signature"))?;
    let v: Value = serde_json::from_slice(&B64.decode(payload)?)?;
    ensure!(
        v["iss"] == client
            && v["sub"] == client
            && v["aud"] == url
            && v["exp"].as_i64().is_some_and(|x| x > now)
            && v["nbf"].as_i64().is_none_or(|x| x <= now + 30),
        "invalid assertion"
    );
    Ok(())
}

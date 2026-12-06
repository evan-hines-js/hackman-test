use anyhow::{Context, Result, ensure};
use aws_lc_rs::{
    encoding::{AsDer, Pkcs8V1Der},
    rand::SystemRandom,
    rsa::KeySize,
    signature::{KeyPair, RSA_PSS_SHA256, RsaKeyPair},
};
use base64::{
    Engine as _,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD as B64},
};
use reqwest::{Client, Method, redirect};
use serde_json::{Value, json};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use url::Url;

pub fn string<'a>(v: &'a Value, key: &str) -> Result<&'a str> {
    v[key].as_str().with_context(|| format!("missing {key}"))
}
pub struct Listener {
    pub http: Client,
    pub base: Url,
    pub pool_api: String,
    key: RsaKeyPair,
    id: String,
    token: String,
    expires: u64,
}
fn now() -> Result<u64> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())
}
impl Listener {
    pub fn client_id(&self) -> &str {
        &self.id
    }
    pub fn identity(&self) -> Result<Value> {
        let key: Pkcs8V1Der<'_> = self
            .key
            .as_der()
            .map_err(|_| anyhow::anyhow!("exporting runner key"))?;
        Ok(json!({"base":self.base.as_str(),"client":self.id,"key":STANDARD.encode(key.as_ref())}))
    }
    pub fn restore(identity: Value) -> Result<Self> {
        let base = Url::parse(string(&identity, "base")?)?;
        let http = Self::http()?;
        let key = RsaKeyPair::from_pkcs8(&STANDARD.decode(string(&identity, "key")?)?)
            .map_err(|_| anyhow::anyhow!("invalid runner key"))?;
        Ok(Self {
            http,
            pool_api: base.join("_apis/distributedtask/pools/1")?.to_string(),
            base,
            key,
            id: string(&identity, "client")?.into(),
            token: String::new(),
            expires: 0,
        })
    }
    fn http() -> Result<Client> {
        Ok(Client::builder()
            .redirect(redirect::Policy::none())
            .timeout(Duration::from_secs(25))
            .build()?)
    }
    pub async fn enroll(origin: &str, org: &str, grant: &str) -> Result<Self> {
        let origin = Url::parse(origin)?;
        ensure!(
            origin.scheme() == "https" || origin.host_str() == Some("127.0.0.1"),
            "runner requires HTTPS or loopback"
        );
        ensure!(
            !org.is_empty()
                && org
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_'),
            "invalid organization"
        );
        let base = origin.join(&format!("/{org}/"))?;
        let http = Self::http()?;
        let enroll: Value = http
            .post(origin.join("/api/v3/actions/runner-registration")?)
            .header("Authorization", format!("RemoteAuth {grant}"))
            .json(&json!({}))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        let token = string(&enroll, "token")?;
        let claims: Value = serde_json::from_slice(
            &B64.decode(token.split('.').nth(1).context("enrollment claims")?)?,
        )?;
        ensure!(
            brokkr_agent::Backend::for_pool(claims["pool"].as_str())
                != brokkr_agent::Backend::Stock,
            "worker requires a native runner registration pool"
        );
        let key = RsaKeyPair::generate(KeySize::Rsa2048)
            .map_err(|_| anyhow::anyhow!("generating runner identity"))?;
        let public = key.public_key();
        let pool_api = base.join("_apis/distributedtask/pools/1")?.to_string();
        let agent: Value=http.post(format!("{pool_api}/agents")).bearer_auth(token)
            .json(&json!({"name":"brokkr-playlet","labels":["self-hosted","playlet","linux"],"authorization":{"publicKey":{
                "modulus":STANDARD.encode(public.modulus().big_endian_without_leading_zero()),
                "exponent":STANDARD.encode(public.exponent().big_endian_without_leading_zero())}}}))
            .send().await?.error_for_status()?.json().await?;
        Ok(Self {
            http,
            base,
            pool_api,
            key,
            id: string(&agent["authorization"], "clientId")?.into(),
            token: String::new(),
            expires: 0,
        })
    }
    async fn refresh(&mut self) -> Result<()> {
        let now = now()?;
        if self.expires > now + 60 {
            return Ok(());
        }
        let url = self.base.join("_apis/oauth2/token")?;
        let claims = json!({"iss":self.id,"sub":self.id,"aud":url.as_str(),"exp":now+300});
        let input = format!(
            "{}.{}",
            B64.encode(br#"{"alg":"PS256"}"#),
            B64.encode(claims.to_string())
        );
        let mut sig = vec![0; self.key.public_key().modulus_len()];
        self.key
            .sign(
                &RSA_PSS_SHA256,
                &SystemRandom::new(),
                input.as_bytes(),
                &mut sig,
            )
            .map_err(|_| anyhow::anyhow!("signing runner assertion"))?;
        let reply: Value = self
            .http
            .post(url)
            .form(&[("client_assertion", format!("{input}.{}", B64.encode(sig)))])
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        self.token = string(&reply, "access_token")?.into();
        self.expires = now + reply["expires_in"].as_u64().unwrap_or(300);
        Ok(())
    }
    pub async fn call(&mut self, method: Method, path: &str) -> Result<Option<Value>> {
        self.refresh().await?;
        let bytes = self
            .http
            .request(method, format!("{}/{}", self.pool_api, path))
            .bearer_auth(&self.token)
            .send()
            .await?
            .error_for_status()?
            .bytes()
            .await?;
        if bytes.is_empty() {
            Ok(None)
        } else {
            Ok(Some(serde_json::from_slice(&bytes)?))
        }
    }
}

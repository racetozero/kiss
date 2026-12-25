//! Signature Version 4, which proves to AWS that a request comes from the owner of a key.

use super::{Keys, encoded};
use hmac::{Hmac, KeyInit as _, Mac as _};
use sha2::{Digest as _, Sha256};
use url::Url;

/// Signs the requests to one service in one region.
#[derive(Clone)]
pub(crate) struct Signer {
    pub keys: Keys,
    pub service: &'static str,
    pub region: String,
}

impl Signer {
    /// Adds the headers of the signature to `headers`, and signs all of them. `date` has the form
    /// `20130524T000000Z`.
    pub fn sign(
        &self,
        method: &str,
        url: &Url,
        headers: &mut Vec<(&'static str, String)>,
        body: &[u8],
        date: &str,
    ) {
        headers.push(("x-amz-date", date.to_owned()));
        if !self.keys.token.is_empty() {
            headers.push(("x-amz-security-token", self.keys.token.clone()));
        }
        let mut host = url.host_str().unwrap_or_default().to_owned();
        if let Some(port) = url.port() {
            host.push_str(&format!(":{port}"));
        }
        let mut signed: Vec<(&str, &str)> = headers
            .iter()
            .map(|(name, value)| (*name, value.trim()))
            .chain([("host", host.as_str())])
            .collect();
        signed.sort_unstable();
        let names: Vec<&str> = signed.iter().map(|(name, _)| *name).collect();
        let names = names.join(";");

        let mut query: Vec<String> = url
            .query_pairs()
            .map(|(name, value)| format!("{}={}", encoded(&name), encoded(&value)))
            .collect();
        query.sort_unstable();
        let mut request = format!(
            "{method}\n{}\n{}\n",
            canonical_path(url.path()),
            query.join("&")
        );
        for (name, value) in &signed {
            request.push_str(&format!("{name}:{value}\n"));
        }
        request.push_str(&format!("\n{names}\n{}", hex(&Sha256::digest(body))));

        let day = &date[..8];
        let scope = format!("{day}/{}/{}/aws4_request", self.region, self.service);
        let secret = format!("AWS4{}", self.keys.secret);
        let key = [day, &self.region, self.service, "aws4_request"]
            .iter()
            .fold(secret.into_bytes(), |key, part| mac(&key, part));
        let digest = hex(&Sha256::digest(&request));
        let signature = mac(
            &key,
            &format!("AWS4-HMAC-SHA256\n{date}\n{scope}\n{digest}"),
        );
        headers.push((
            "authorization",
            format!(
                "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={names}, Signature={}",
                self.keys.id,
                hex(&signature)
            ),
        ));
    }
}

/// The path without empty segments, and with the bytes that are sent encoded once more.
fn canonical_path(path: &str) -> String {
    let segments = path.split('/').filter(|segment| !segment.is_empty());
    let mut out: String = segments
        .map(|segment| format!("/{}", encoded(segment)))
        .collect();
    if path.ends_with('/') {
        out.push('/');
    }
    out
}

fn mac(key: &[u8], text: &str) -> Vec<u8> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("a key can have any length");
    mac.update(text.as_bytes());
    mac.finalize().into_bytes().to_vec()
}

pub(super) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// From the documentation of Signature Version 4, "GET iam ListUsers".
    #[test]
    fn the_signature_matches_the_example_of_aws() {
        let signer = Signer {
            keys: Keys {
                id: "AKIDEXAMPLE".into(),
                secret: "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY".into(),
                token: String::new(),
            },
            service: "iam",
            region: "us-east-1".into(),
        };
        let url =
            Url::parse("https://iam.amazonaws.com/?Action=ListUsers&Version=2010-05-08").unwrap();
        let mut headers = vec![(
            "content-type",
            "application/x-www-form-urlencoded; charset=utf-8".to_owned(),
        )];
        signer.sign("GET", &url, &mut headers, b"", "20150830T123600Z");
        assert_eq!(
            headers.last().unwrap().1,
            "AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/20150830/us-east-1/iam/aws4_request, SignedHeaders=content-type;host;x-amz-date, Signature=5d672d79c15b13162d9279b0855cfba6789a8edb4c82c400e06b5924a6f2b5d7"
        );
    }

    #[test]
    fn the_path_is_encoded_again_for_the_signature() {
        let url = Url::parse("https://h/model/a%3Ab/x//./").unwrap();
        assert_eq!(canonical_path(url.path()), "/model/a%253Ab/x/");
        assert_eq!(canonical_path("/"), "/");
    }
}

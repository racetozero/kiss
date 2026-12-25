//! `~/.aws/config` and `~/.aws/credentials`, and the credential that a profile there leads to.

use super::Keys;
use super::credentials::{CredentialError, Result, Search, keys_from_process, session_name};
use crate::environment::Environment;
use std::collections::HashMap;

pub(super) type Settings = HashMap<String, String>;

/// Both files, merged.
#[derive(Default)]
pub(super) struct Files {
    pub profiles: HashMap<String, Settings>,
    pub sessions: HashMap<String, Settings>,
}

/// The error of a profile that cannot work.
pub(super) fn bad_profile(why: impl std::fmt::Display) -> CredentialError {
    CredentialError::Invalid(format!("ProfileFile provider could not be built: {why}"))
}

const BLANK: [char; 2] = [' ', '\t'];

/// The line without its comment. A comment behind a setting needs a blank before it.
fn without_comment(line: &str, needs_blank: bool) -> &str {
    let mut before = None;
    let end = line.find(|character| {
        let is_start =
            matches!(character, '#' | ';') && (!needs_blank || matches!(before, Some(' ' | '\t')));
        before = Some(character);
        is_start
    });
    line[..end.unwrap_or(line.len())].trim_matches(BLANK)
}

fn is_name(text: &str) -> bool {
    text.bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || b"_-/.%@:+".contains(&byte))
}

/// `("profile", "x")` for `profile x`, and `("", "x")` for `x`.
fn section_name(raw: &str) -> (&str, &str) {
    let raw = raw.trim_matches(BLANK);
    raw.split_once(BLANK)
        .map_or(("", raw), |(prefix, name)| (prefix, name.trim()))
}

impl Files {
    pub fn read(env: &Environment) -> Result<Self> {
        let mut files = Self::default();
        for (variable, standard) in [
            ("AWS_CONFIG_FILE", "~/.aws/config"),
            ("AWS_SHARED_CREDENTIALS_FILE", "~/.aws/credentials"),
        ] {
            let path = env.expand_home(env.var(variable).unwrap_or(standard));
            let text = std::fs::read_to_string(path).unwrap_or_default();
            files
                .add(&text, variable == "AWS_CONFIG_FILE")
                .ok_or_else(|| bad_profile("invalid profile: could not parse profile file"))?;
        }
        Ok(files)
    }

    /// Adds the settings of one file, which replace those of a file before it. Answers `None` when
    /// a line has no meaning.
    fn add(&mut self, text: &str, is_config: bool) -> Option<()> {
        let mut sections: Vec<(&str, Settings)> = Vec::new();
        let mut current = None;
        let mut setting = String::new();
        // The setting has no value of its own, so the lines below it are settings too.
        let mut is_group = false;
        for line in text.lines() {
            if line.trim_matches(BLANK).is_empty() || line.starts_with(['#', ';']) {
                continue;
            }
            if line.starts_with('[') {
                let name = without_comment(line, false)
                    .strip_prefix('[')?
                    .strip_suffix(']')?;
                let known = sections.iter().position(|(known, _)| *known == name);
                current = Some(known.unwrap_or(sections.len()));
                if known.is_none() {
                    sections.push((name, Settings::new()));
                }
                setting.clear();
                continue;
            }
            let (_, settings) = &mut sections[current?];
            if line.starts_with(BLANK) {
                // A line that goes on with the setting above it.
                if setting.is_empty() || is_group && !line.contains('=') {
                    return None;
                }
                let value = settings.entry(setting.clone()).or_default();
                value.push('\n');
                value.push_str(line.trim_matches(BLANK));
                continue;
            }
            let (name, value) = without_comment(line, true).split_once('=')?;
            setting = name.trim_matches(BLANK).to_ascii_lowercase();
            if setting.is_empty() {
                return None;
            }
            let value = value.trim_matches(BLANK);
            is_group = value.is_empty();
            settings.insert(setting.clone(), value.to_owned());
        }
        let has_long_default = sections
            .iter()
            .any(|(raw, _)| section_name(raw) == ("profile", "default"));
        for (raw, settings) in sections {
            let (prefix, name) = section_name(raw);
            // In the config file only the default profile may go without a prefix. In the other file
            // no section has one.
            let target = match prefix {
                "" if !is_config || name == "default" && !has_long_default => &mut self.profiles,
                "profile" if is_config => &mut self.profiles,
                "sso-session" if is_config => &mut self.sessions,
                _ => continue,
            };
            if is_name(name) {
                let settings = settings.into_iter().filter(|(name, _)| is_name(name));
                target.entry(name.to_owned()).or_default().extend(settings);
            }
        }
        Some(())
    }
}

impl Search<'_> {
    /// Follows `source_profile` from the selected profile to one with a credential, and then
    /// assumes each role on the way back.
    pub(super) async fn keys_from_profile(&self) -> Result<Keys> {
        let files = self.files.as_ref().map_err(Clone::clone)?;
        let mut name = self
            .profile
            .or_else(|| self.env.var("AWS_PROFILE"))
            .unwrap_or("default");
        if files.profiles.is_empty() || name == "default" && !files.profiles.contains_key("default")
        {
            return Err(CredentialError::NotLoaded(String::new()));
        }
        let mut visited: Vec<&str> = Vec::new();
        let mut roles: Vec<(&str, &Settings)> = Vec::new();
        let mut keys = loop {
            let Some(profile) = files.profiles.get(name) else {
                let from = visited.last().unwrap_or(&"the root profile");
                return Err(CredentialError::NotLoaded(format!(
                    "profile `{name}` was not defined: could not find source profile {name} referenced from {from}"
                )));
            };
            if visited.contains(&name) {
                return Err(bad_profile(format!(
                    "profile formed an infinite loop. first we loaded {visited:?}, then attempted to reload {name}"
                )));
            }
            visited.push(name);
            let is_source = visited.len() > 1;
            if is_source
                && profile.contains_key("aws_access_key_id")
                && profile.contains_key("aws_secret_access_key")
            {
                break static_keys(profile, name)?;
            }
            let role = profile
                .get("role_arn")
                .filter(|_| !profile.contains_key("web_identity_token_file"));
            let Some(role) = role else {
                break self
                    .keys_of_profile(files, profile, name, is_source)
                    .await?;
            };
            let next = match (
                profile.get("source_profile"),
                profile.get("credential_source"),
            ) {
                (Some(_), Some(_)) => {
                    return Err(bad_profile(format!(
                        "invalid credential source in `{name}`: profile contained both source_profile and credential_source. Only one or the other can be defined"
                    )));
                }
                (None, None) => {
                    return Err(bad_profile(format!(
                        "invalid credential source in `{name}`: profile must contain `source_profile` or `credential_source` but neither were defined"
                    )));
                }
                (next, _) => next,
            };
            roles.push((role, profile));
            match next {
                Some(next) if next != name => name = next,
                // The profile itself has the credential for its role.
                _ => break self.keys_of_profile(files, profile, name, false).await?,
            }
        };
        for (role, profile) in roles.into_iter().rev() {
            let session = profile.get("role_session_name").map(String::as_str);
            let session = session_name(session, "assume-role-from-profile");
            let mut fields = vec![("RoleArn", role), ("RoleSessionName", session.as_str())];
            if let Some(id) = profile.get("external_id") {
                fields.push(("ExternalId", id));
            }
            keys = self.ask_sts("AssumeRole", &fields, Some(keys)).await?;
        }
        Ok(keys)
    }

    /// The credential that a profile itself has. `is_source` says that another profile led to it.
    async fn keys_of_profile(
        &self,
        files: &Files,
        profile: &Settings,
        name: &str,
        is_source: bool,
    ) -> Result<Keys> {
        if let Some(source) = profile.get("credential_source") {
            return match source.to_ascii_lowercase().as_str() {
                "environment" => self.keys_from_environment(),
                "ecscontainer" => self.keys_from_container().await,
                "ec2instancemetadata" => self.keys_from_instance().await,
                _ => Err(bad_profile(format!(
                    "profile referenced `{source}` provider but that provider is not supported"
                ))),
            };
        }
        if let (Some(role), Some(file)) = (
            profile.get("role_arn"),
            profile.get("web_identity_token_file"),
        ) {
            let session = profile.get("role_session_name").map(String::as_str);
            let session = session_name(session, "web-identity-token-profile");
            return self.assume_role_with_file(file, role, &session).await;
        }
        let uses_sso = [
            "sso_account_id",
            "sso_region",
            "sso_role_name",
            "sso_start_url",
            "sso_session",
        ];
        if uses_sso
            .iter()
            .any(|setting| profile.contains_key(*setting))
        {
            return self.keys_from_sso(files, profile, name).await;
        }
        if profile.contains_key("login_session") {
            return Err(bad_profile(
                "This behavior requires following cargo feature(s) enabled: credentials-login. In order to use an active login session, the `credentials-login` feature must be enabled.",
            ));
        }
        if let Some(command) = profile.get("credential_process") {
            return keys_from_process(command).await;
        }
        static_keys(profile, name).map_err(|error| {
            if !is_source {
                return error;
            }
            let why = match &error {
                CredentialError::Invalid(why) => {
                    why.trim_prefix("ProfileFile provider could not be built: ")
                }
                _ => "",
            };
            bad_profile(format!(
                "invalid credential source in `{name}`: could not load source profile: {why}"
            ))
        })
    }
}

fn static_keys(profile: &Settings, name: &str) -> Result<Keys> {
    let setting = |name: &str| profile.get(name).cloned();
    let id = setting("aws_access_key_id");
    let secret = setting("aws_secret_access_key");
    let token = setting("aws_session_token");
    let lacks = |setting: &str| {
        bad_profile(format!(
            "invalid credential source in `{name}`: profile missing {setting}"
        ))
    };
    if id.is_none() && secret.is_none() && token.is_none() {
        return Err(CredentialError::NotLoaded(String::new()));
    }
    Ok(Keys {
        id: id.ok_or_else(|| lacks("aws_access_key_id"))?,
        secret: secret.ok_or_else(|| lacks("aws_secret_access_key"))?,
        token: token.unwrap_or_default(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The keys that these files give, as `id secret token`, or why there are none.
    async fn keys(config: &str, credentials: &str, profile: Option<&str>) -> String {
        let home = tempfile::tempdir().unwrap();
        let folder = home.path().join(".aws");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("config"), config).unwrap();
        std::fs::write(folder.join("credentials"), credentials).unwrap();
        let env = Environment {
            vars: HashMap::new(),
            home: Some(home.path().to_owned()),
        };
        let search = Search {
            env: &env,
            region: "us-east-1",
            profile,
            files: Files::read(&env),
        };
        match search.keys_from_profile().await {
            Ok(Keys { id, secret, token }) => format!("{id} {secret} {token}"),
            Err(error) => error.to_string(),
        }
    }

    #[tokio::test]
    async fn keys_come_from_the_profile_files() {
        assert_eq!(
            keys(
                "[default]\naws_access_key_id = C\naws_secret_access_key = s # note\n",
                "",
                None
            )
            .await,
            "C s "
        );
        assert_eq!(
            keys(
                "[default]\naws_access_key_id = C\naws_secret_access_key = s\n",
                "[default]\naws_access_key_id = F\n",
                None
            )
            .await,
            "F s "
        );
        assert_eq!(
            keys(
                "[profile p]\nAWS_ACCESS_KEY_ID=P\naws_secret_access_key=s;x\naws_session_token = t\n[p]\naws_access_key_id=no\n",
                "",
                Some("p")
            )
            .await,
            "P s;x t"
        );
        assert_eq!(
            keys(
                "[default]\ns3 =\n  max = 1\n[sso-session a]\nx=1\n[default] # again\naws_access_key_id = A\naws_secret_access_key=B\n",
                "",
                None
            )
            .await,
            "A B "
        );
        assert_eq!(
            keys("", "", None).await,
            "the credential provider was not enabled"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_command_can_give_the_keys() {
        assert_eq!(
            keys(
                "[default]\ncredential_process = printf '{\"Version\":1,\"AccessKeyId\":\"A\",\"SecretAccessKey\":\"B\"}'\n",
                "",
                None
            )
            .await,
            "A B "
        );
    }

    #[tokio::test]
    async fn wrong_files_say_what_is_wrong() {
        for config in [
            "[default]\nnonsense\n",
            "x = 1\n",
            "[default\n",
            "[a]\n x\n",
        ] {
            assert_eq!(
                keys(config, "", None).await,
                "the credentials provider was not properly configured: ProfileFile provider could not be built: invalid profile: could not parse profile file",
                "{config}"
            );
        }
        let both_ways = "[profile a]\nrole_arn=x\nsource_profile=b\n[profile b]\nrole_arn=y\nsource_profile=a\n";
        assert!(
            keys(both_ways, "", Some("a")).await.ends_with(
                r#"infinite loop. first we loaded ["a", "b"], then attempted to reload a"#
            )
        );
    }
}

#!/usr/bin/env bash
set -euo pipefail

config=$(tr -d '\r' < libs/hbb_common/src/config.rs)

require_config() {
  if ! grep -Fxq -- "$1" <<< "$config"; then
    printf 'Invalid Dovarek configuration: %s\n' "$2" >&2
    exit 1
  fi
}

require_config 'pub const RENDEZVOUS_SERVERS: &[&str] = &["remote.dovarek.com"];' \
  'expected remote.dovarek.com as the sole default rendezvous host'
require_config 'pub const RS_PUB_KEY: &str = "AbpqUGFtURw+gINiwUv531eVeUlowTldndL1dpGlgco=";' \
  'expected the pinned rendezvous public key'
require_config 'pub const RENDEZVOUS_PORT: i32 = 21116;' 'expected rendezvous port 21116'
require_config 'pub const RELAY_PORT: i32 = 21117;' 'expected relay port 21117'
require_config '    pub static ref APP_NAME: RwLock<String> = RwLock::new("Dovarek-Remote-Support".to_owned());' \
  'expected the Dovarek application identifier'
require_config '    pub static ref ORG: RwLock<String> = RwLock::new("com.dovarek".to_owned());' \
  'expected the Dovarek macOS organization identifier'

if grep -Eiq 'rs-[a-z0-9-]+\.rustdesk\.com' <<< "$config"; then
  printf '%s\n' 'Invalid Dovarek configuration: public RustDesk rendezvous host found' >&2
  exit 1
fi

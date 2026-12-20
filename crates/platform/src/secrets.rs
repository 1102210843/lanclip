use keyring::{Entry, Error as KeyringError};
use lanclip_core::{crypto::DeviceIdentity, DeviceId};

use crate::KEYCHAIN_SERVICE;

const IDENTITY_ACCOUNT: &str = "device-identity-v1";

/// Keychain-backed storage. There is deliberately no plaintext fallback.
#[derive(Clone, Copy, Debug)]
pub struct SecretStore;

impl Default for SecretStore {
    fn default() -> Self {
        Self
    }
}

impl SecretStore {
    pub fn new() -> Self {
        Self
    }
    fn entry(account: &str) -> Result<Entry, String> {
        Entry::new(KEYCHAIN_SERVICE, account).map_err(|e| format!("无法打开系统钥匙串：{e}"))
    }
    fn get(account: &str) -> Result<Option<Vec<u8>>, String> {
        match Self::entry(account)?.get_password() {
            Ok(value) => hex::decode(value)
                .map(Some)
                .map_err(|_| "钥匙串中的密钥格式无效".to_string()),
            Err(KeyringError::NoEntry) => Ok(None),
            Err(error) => Err(format!("无法读取系统钥匙串：{error}")),
        }
    }
    fn set(account: &str, value: &[u8]) -> Result<(), String> {
        Self::entry(account)?
            .set_password(&hex::encode(value))
            .map_err(|e| format!("无法写入系统钥匙串：{e}"))
    }
    fn delete(account: &str) -> Result<(), String> {
        match Self::entry(account)?.delete_credential() {
            Ok(()) | Err(KeyringError::NoEntry) => Ok(()),
            Err(error) => Err(format!("无法删除系统钥匙串项目：{error}")),
        }
    }
    pub fn load_or_create_identity(&self) -> Result<DeviceIdentity, String> {
        if let Some(bytes) = Self::get(IDENTITY_ACCOUNT)? {
            let secret: [u8; 32] = bytes
                .try_into()
                .map_err(|_| "设备身份密钥长度无效".to_string())?;
            return Ok(DeviceIdentity::from_secret(secret));
        }
        let identity = DeviceIdentity::generate();
        Self::set(IDENTITY_ACCOUNT, identity.secret_bytes())?;
        Ok(identity)
    }
    fn peer_account(id: DeviceId) -> String {
        format!("peer-psk-v1-{id}")
    }
    pub fn load_peer_psk(&self, id: DeviceId) -> Result<Option<[u8; 32]>, String> {
        let Some(bytes) = Self::get(&Self::peer_account(id))? else {
            return Ok(None);
        };
        bytes
            .try_into()
            .map(Some)
            .map_err(|_| "配对密钥长度无效".to_string())
    }
    pub fn store_peer_psk(&self, id: DeviceId, psk: &[u8; 32]) -> Result<(), String> {
        Self::set(&Self::peer_account(id), psk)
    }
    pub fn delete_peer_psk(&self, id: DeviceId) -> Result<(), String> {
        Self::delete(&Self::peer_account(id))
    }
    pub fn delete_identity(&self) -> Result<(), String> {
        Self::delete(IDENTITY_ACCOUNT)
    }
}

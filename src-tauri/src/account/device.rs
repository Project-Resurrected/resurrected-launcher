//! This Windows user's device key (#432): an ECDSA P-256 key in the Windows key
//! store, not exportable. A signed grant names its public half, and the game
//! checks that it can sign with the private one, so a grant copied to another
//! computer or Windows user is worth nothing.

use std::io;

/// The persisted key's name. The game opens the same one.
pub const DEVICE_KEY: &str = "Project Resurrected account device";

/// The key grants are made out to. Production: [`CngKey`].
pub trait DeviceKey: Send + Sync {
    /// The public key, `X || Y` as 86 characters of unpadded base64url. Made
    /// first when there is none.
    fn public(&self) -> io::Result<String>;
    /// Deletes the key for good; none is not an error.
    fn delete(&self) -> io::Result<()>;
}

/// A named key of the current user in the Microsoft software key storage provider.
pub struct CngKey(pub String);

/// The launcher ships for Windows only; elsewhere there is no key and no grant.
#[cfg(not(windows))]
impl DeviceKey for CngKey {
    fn public(&self) -> io::Result<String> {
        Err(io::ErrorKind::Unsupported.into())
    }

    fn delete(&self) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

#[cfg(windows)]
mod cng {
    use std::io;
    use std::ptr::null;

    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use base64::Engine;
    use windows_sys::core::{HRESULT, PCWSTR};
    use windows_sys::Win32::Foundation::NTE_BAD_KEYSET;
    use windows_sys::Win32::Security::Cryptography::{
        NCryptCreatePersistedKey, NCryptDeleteKey, NCryptExportKey, NCryptFinalizeKey,
        NCryptFreeObject, NCryptGetProperty, NCryptOpenKey, NCryptOpenStorageProvider,
        BCRYPT_ECCPUBLIC_BLOB, BCRYPT_ECDSA_PUBLIC_P256_MAGIC, MS_KEY_STORAGE_PROVIDER,
        NCRYPT_ALGORITHM_PROPERTY, NCRYPT_ECDSA_P256_ALGORITHM, NCRYPT_EXPORT_POLICY_PROPERTY,
        NCRYPT_SILENT_FLAG,
    };

    use super::{CngKey, DeviceKey};

    /// A provider or key handle, freed once.
    pub(super) struct Handle(pub(super) usize);

    impl Drop for Handle {
        fn drop(&mut self) {
            // SAFETY: a live handle this value owns.
            unsafe { NCryptFreeObject(self.0) };
        }
    }

    fn ok(result: HRESULT) -> io::Result<()> {
        if result < 0 {
            return Err(io::Error::from_raw_os_error(result));
        }
        Ok(())
    }

    fn property(key: &Handle, name: PCWSTR) -> io::Result<Vec<u8>> {
        let (mut value, mut len) = (vec![0u8; 128], 0);
        // SAFETY: a live key, a static name and a buffer of the stated size.
        ok(unsafe {
            NCryptGetProperty(
                key.0,
                name,
                value.as_mut_ptr(),
                value.len() as u32,
                &mut len,
                NCRYPT_SILENT_FLAG,
            )
        })?;
        value.truncate(len as usize);
        Ok(value)
    }

    /// An ECDSA P-256 key that Windows never exports.
    fn stays_here(key: &Handle) -> io::Result<bool> {
        let p256: Vec<u8> = "ECDSA_P256\0"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        Ok(property(key, NCRYPT_ALGORITHM_PROPERTY)? == p256
            && property(key, NCRYPT_EXPORT_POLICY_PROPERTY)? == 0u32.to_le_bytes())
    }

    fn remove(key: Handle) -> io::Result<()> {
        // SAFETY: a live key; a successful delete frees the handle itself.
        ok(unsafe { NCryptDeleteKey(key.0, NCRYPT_SILENT_FLAG) })?;
        std::mem::forget(key);
        Ok(())
    }

    impl CngKey {
        fn name(&self) -> Vec<u16> {
            self.0.encode_utf16().chain(Some(0)).collect()
        }

        fn provider() -> io::Result<Handle> {
            let mut provider = 0;
            // SAFETY: a static name and a live out pointer.
            ok(unsafe { NCryptOpenStorageProvider(&mut provider, MS_KEY_STORAGE_PROVIDER, 0) })?;
            Ok(Handle(provider))
        }

        /// The stored key, `None` when there is none.
        pub(super) fn open(&self, provider: &Handle) -> io::Result<Option<Handle>> {
            let mut key = 0;
            // SAFETY: a live provider, a NUL-terminated name and a live out pointer.
            let result = unsafe {
                NCryptOpenKey(
                    provider.0,
                    &mut key,
                    self.name().as_ptr(),
                    0,
                    NCRYPT_SILENT_FLAG,
                )
            };
            if result == NTE_BAD_KEYSET {
                return Ok(None);
            }
            ok(result)?;
            Ok(Some(Handle(key)))
        }

        fn create(&self, provider: &Handle) -> io::Result<Handle> {
            let mut key = 0;
            // SAFETY: as in `open`. The export policy stays the default: never.
            ok(unsafe {
                NCryptCreatePersistedKey(
                    provider.0,
                    &mut key,
                    NCRYPT_ECDSA_P256_ALGORITHM,
                    self.name().as_ptr(),
                    0,
                    0,
                )
            })?;
            let key = Handle(key);
            // SAFETY: the live key made above; only this call stores it.
            ok(unsafe { NCryptFinalizeKey(key.0, NCRYPT_SILENT_FLAG) })?;
            Ok(key)
        }
    }

    impl DeviceKey for CngKey {
        fn public(&self) -> io::Result<String> {
            let provider = Self::provider()?;
            let key = match self.open(&provider)? {
                Some(key) if stays_here(&key)? => key,
                // One made beforehand could have been copied elsewhere.
                Some(key) => {
                    remove(key)?;
                    self.create(&provider)?
                }
                None => self.create(&provider)?,
            };
            // BCRYPT_ECCKEY_BLOB: the magic, the coordinate size, X, Y.
            let (mut blob, mut len) = ([0u8; 72], 0);
            // SAFETY: a live key and a buffer of the stated size.
            ok(unsafe {
                NCryptExportKey(
                    key.0,
                    0,
                    BCRYPT_ECCPUBLIC_BLOB,
                    null(),
                    blob.as_mut_ptr(),
                    blob.len() as u32,
                    &mut len,
                    0,
                )
            })?;
            let (head, xy) = blob.split_at(8);
            if len != 72
                || head[..4] != BCRYPT_ECDSA_PUBLIC_P256_MAGIC.to_le_bytes()
                || head[4..] != 32u32.to_le_bytes()
            {
                return Err(io::ErrorKind::InvalidData.into());
            }
            Ok(URL_SAFE_NO_PAD.encode(xy))
        }

        fn delete(&self) -> io::Result<()> {
            let provider = Self::provider()?;
            self.open(&provider)?.map_or(Ok(()), remove)
        }
    }

    /// The real key store, under a name of this test process only: the key keeps
    /// its identity, signs what its public half verifies, never leaves the store,
    /// and is another one after a delete. One made beforehand that is exportable or
    /// of another kind is replaced.
    #[cfg(test)]
    #[test]
    fn the_real_key_signs_for_its_public_half_until_deleted() {
        use std::ptr::null_mut;
        use windows_sys::Win32::Security::Cryptography::{
            BCryptDestroyKey, BCryptImportKeyPair, BCryptVerifySignature, NCryptSetProperty,
            NCryptSignHash, BCRYPT_ECCPRIVATE_BLOB, BCRYPT_ECDSA_P256_ALG_HANDLE,
            NCRYPT_ALLOW_EXPORT_FLAG, NCRYPT_ALLOW_PLAINTEXT_EXPORT_FLAG,
            NCRYPT_ECDSA_P384_ALGORITHM,
        };
        struct Gone(CngKey);
        impl Drop for Gone {
            fn drop(&mut self) {
                let _ = self.0.delete();
            }
        }
        let name = format!("Project Resurrected test {}", std::process::id());
        let key = Gone(CngKey(name.clone()));
        let key = &key.0;
        key.delete().unwrap();
        let first = key.public().unwrap();
        assert_eq!(first.len(), 86);
        assert_eq!(CngKey(name).public().unwrap(), first, "kept in the store");

        let provider = CngKey::provider().unwrap();
        let open = key.open(&provider).unwrap().unwrap();
        let (hash, mut sig, mut len) = ([7u8; 32], [0u8; 64], 0);
        let mut public = BCRYPT_ECDSA_PUBLIC_P256_MAGIC.to_le_bytes().to_vec();
        public.extend(32u32.to_le_bytes());
        public.extend(URL_SAFE_NO_PAD.decode(&first).unwrap());
        let mut theirs = null_mut();
        // SAFETY: live handles and buffers of the stated sizes throughout.
        unsafe {
            let signed = NCryptSignHash(
                open.0,
                null(),
                hash.as_ptr(),
                32,
                sig.as_mut_ptr(),
                64,
                &mut len,
                NCRYPT_SILENT_FLAG,
            );
            assert_eq!((signed, len), (0, 64));
            let imported = BCryptImportKeyPair(
                BCRYPT_ECDSA_P256_ALG_HANDLE,
                null_mut(),
                BCRYPT_ECCPUBLIC_BLOB,
                &mut theirs,
                public.as_ptr(),
                public.len() as u32,
                0,
            );
            assert_eq!(imported, 0);
            let verify = |sig: &[u8; 64]| {
                BCryptVerifySignature(theirs, null(), hash.as_ptr(), 32, sig.as_ptr(), 64, 0)
            };
            assert_eq!(verify(&sig), 0);
            sig[0] ^= 1;
            assert_ne!(verify(&sig), 0);
            BCryptDestroyKey(theirs);
            let mut private = [0u8; 256];
            let exported = NCryptExportKey(
                open.0,
                0,
                BCRYPT_ECCPRIVATE_BLOB,
                null(),
                private.as_mut_ptr(),
                private.len() as u32,
                &mut len,
                0,
            );
            assert!(exported < 0, "the private half is not exportable");
        }
        drop(open);

        key.delete().unwrap();
        key.delete().unwrap();
        assert!(key.open(&provider).unwrap().is_none());
        let second = key.public().unwrap();
        assert_ne!(second, first);

        let exportable = NCRYPT_ALLOW_EXPORT_FLAG | NCRYPT_ALLOW_PLAINTEXT_EXPORT_FLAG;
        for (algorithm, policy) in [
            (NCRYPT_ECDSA_P256_ALGORITHM, exportable),
            (NCRYPT_ECDSA_P384_ALGORITHM, 0),
        ] {
            key.delete().unwrap();
            let mut made = 0;
            // SAFETY: live handles, a NUL-terminated name and a 4-byte value.
            unsafe {
                let name = key.name();
                let created =
                    NCryptCreatePersistedKey(provider.0, &mut made, algorithm, name.as_ptr(), 0, 0);
                assert_eq!(created, 0);
                let set = NCryptSetProperty(
                    made,
                    NCRYPT_EXPORT_POLICY_PROPERTY,
                    policy.to_le_bytes().as_ptr(),
                    4,
                    0,
                );
                assert_eq!(set, 0);
                assert_eq!(NCryptFinalizeKey(made, NCRYPT_SILENT_FLAG), 0);
            }
            let made = Handle(made);
            assert!(!stays_here(&made).unwrap());
            drop(made);
            let fresh = key.public().unwrap();
            let open = key.open(&provider).unwrap().unwrap();
            assert!(stays_here(&open).unwrap());
            assert_eq!(key.public().unwrap(), fresh, "replaced once");
        }
    }
}

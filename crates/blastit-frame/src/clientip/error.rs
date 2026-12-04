/// What a `BLASTIT_TRUSTED_PROXIES` or `BLASTIT_CLIENT_IP_HEADER` value could
/// not be read.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ClientIpError {
    /// An entry of the trusted proxy list.
    #[error("`{value}` is not a trusted proxy: {reason}")]
    Proxy {
        /// The entry as it was written.
        value: String,
        /// What is wrong with it.
        reason: String,
    },
    /// A client-IP header name.
    #[error("`{value}` is not a header name")]
    Header {
        /// The value as it was written.
        value: String,
    },
}

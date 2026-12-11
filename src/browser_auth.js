// The collection browser supports password/OTP sign-in, without native passkey UI.
(() => {
  if (typeof PublicKeyCredential !== 'undefined') {
    PublicKeyCredential.isUserVerifyingPlatformAuthenticatorAvailable = async () => false;
    PublicKeyCredential.isConditionalMediationAvailable = async () => false;
    if (PublicKeyCredential.getClientCapabilities) {
      PublicKeyCredential.getClientCapabilities = async () => ({});
    }
  }
  const credentials = navigator.credentials;
  if (!credentials) return;
  for (const method of ['get', 'create']) {
    const original = credentials[method];
    if (typeof original !== 'function') continue;
    credentials[method] = function (options) {
      if (options?.publicKey) {
        return Promise.reject(new DOMException(
          'Passkeys are unavailable in the collection browser. Use password sign-in.',
          'NotAllowedError'
        ));
      }
      return original.call(this, options);
    };
  }
})();

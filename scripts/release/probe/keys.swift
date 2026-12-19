// Only invoked from the isolated smoke test, with an anonymous pipe for stdout.
import Foundation
import CryptoKit
let key = Curve25519.Signing.PrivateKey()
if isatty(STDOUT_FILENO) == 0 {
    print(key.publicKey.rawRepresentation.base64EncodedString())
    print(key.rawRepresentation.base64EncodedString())
    exit(0)
}
exit(1)

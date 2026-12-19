// Verify with the *client's public key*, independently of sign_update and Keychain.
import Foundation
import CryptoKit

func fail(_ message: String) -> Never {
    FileHandle.standardError.write(Data((message + "\n").utf8))
    exit(1)
}
let args = CommandLine.arguments
guard args.count == 11, let raw = Data(base64Encoded: args[1]) else { fail("Missing public key") }
let key = try Curve25519.Signing.PublicKey(rawRepresentation: raw)
for offset in [2, 5, 8] {
    let blob = try Data(contentsOf: URL(fileURLWithPath: args[offset]), options: .mappedIfSafe)
    guard let length = Int(args[offset + 1]), length > 0, length <= blob.count,
          let signature = Data(base64Encoded: args[offset + 2]),
          key.isValidSignature(signature, for: blob.prefix(length)) else {
        fail(offset == 2 ? "Invalid signed feed" : "Invalid signed disk image")
    }
}
print("Verified Ed25519 signatures for appcast and both DMGs")

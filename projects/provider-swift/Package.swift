// swift-tools-version: 5.9
import PackageDescription

let package = Package(
    name: "BiatecFeatureProvider",
    platforms: [.iOS(.v15), .macOS(.v12), .watchOS(.v8), .tvOS(.v15)],
    products: [
        .library(name: "BiatecFeatureProvider", targets: ["BiatecFeatureProvider"])
    ],
    dependencies: [
        // Before 1.0 a minor version of the SDK may break its providers.
        .package(url: "https://github.com/open-feature/swift-sdk", .upToNextMinor(from: "0.7.1"))
    ],
    targets: [
        .target(
            name: "BiatecFeatureProvider",
            dependencies: [.product(name: "OpenFeature", package: "swift-sdk")],
            resources: [.copy("PrivacyInfo.xcprivacy")]
        ),
        .testTarget(
            name: "BiatecFeatureProviderTests",
            dependencies: ["BiatecFeatureProvider", .product(name: "OpenFeature", package: "swift-sdk")]
        ),
    ]
)

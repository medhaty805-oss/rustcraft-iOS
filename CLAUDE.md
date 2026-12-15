name: Build iOS IPA
on:
  push:
    branches: [ main ]
  workflow_dispatch:

jobs:
  build-ipa:
    runs-on: macos-latest
    steps:
      - uses: actions/checkout@v4

      - name: Install Rust iOS Target & XcodeGen
        run: |
          rustup target add aarch64-apple-ios
          brew install xcodegen

      - name: Build Rust Static Library
        run: cargo build --release --target aarch64-apple-ios

      - name: Generate Xcode Project & Unsigned IPA
        run: |
          xcodegen generate
          xcodebuild -project RustCraft.xcodeproj \
            -scheme RustCraft \
            -configuration Release \
            -sdk iphoneos \
            -archivePath build/RustCraft.xcarchive \
            CODE_SIGNING_ALLOWED=NO \
            archive
          mkdir -p build/Payload
          cp -r build/RustCraft.xcarchive/Products/Applications/*.app build/Payload/
          cd build && zip -r RustCraft.ipa Payload

      - name: Upload IPA Artifact
        uses: actions/upload-artifact@v4
        with:
          name: RustCraft-iOS-IPA
          path: build/RustCraft.ipa

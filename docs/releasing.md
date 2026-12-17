# Release และ auto-update

Fuji เช็ค update จาก GitHub Releases ของ `mizzion-work/fuji` เอง repo เป็น private
ตัว app เลยใช้ GitHub token ที่ fuji มีอยู่แล้ว (sign in GitHub ในแท็บ Pull Requests,
`GITHUB_TOKEN` หรือ git credential helper) ถ้าไม่มี token หน้า Settings จะบอกตรง ๆ

## Channel

- **Stable**: เอาแค่ release ปกติ (version ไม่มีส่วน pre-release และ release ไม่ได้ติ๊ก pre-release)
- **Beta**: เอา pre-release ด้วย เช่น `0.3.0-beta.1`

เลือกได้ที่ Settings ▸ General ▸ Updates ปิด "Check automatically" ได้ ปุ่ม "Check for Updates…"
อยู่ในเมนู Fuji และ command palette

app เช็คตอนเปิด 20 วินาที แล้วทุก 6 ชั่วโมง เจอ version ใหม่จะโหลดไว้ใน
`~/Library/Caches/com.mizzion-work.fuji/updates` แล้วขึ้น notification "Restart to Update"

ก่อนติดตั้ง updater ตรวจ:
1. SHA-256 ของ zip ตรงกับไฟล์ `.sha256` ใน release (ไม่มีไฟล์นี้ = ไม่ติดตั้ง)
2. `codesign --verify --deep --strict` ผ่าน, bundle id เป็น `com.mizzion-work.fuji`
3. Team ID ของ update ตรงกับ `FUJI_TEAM_ID` ที่ฝังตอน build (ถ้าไม่มี ใช้ team ที่ sign ตัวที่รันอยู่)
4. `spctl --assess` ผ่าน (notarized แล้ว)

ผ่านแล้วถึงสลับ `Fuji.app` (ตัวเก่าย้ายไปที่ staging ก่อน ถ้าพังย้ายกลับ) แล้ว relaunch
ถ้า Fuji.app อยู่ในที่ที่เขียนไม่ได้ หรือรันจาก `cargo run` จะเปิดหน้า release ให้โหลดเองแทน

## ออก release

1. แก้ `version` ใน `Cargo.toml` (`[workspace.package]`) เช่น `0.2.0` หรือ `0.3.0-beta.1` แล้ว push
2. push tag ให้ตรง version:
   ```sh
   git tag v0.2.0 && git push origin v0.2.0
   ```
3. workflow `.github/workflows/release.yml` build → sign → notarize → staple → สร้าง GitHub Release
   (version ที่มี `-` จะเป็น pre-release เข้า Beta เท่านั้น)

ไฟล์ใน release:
- `Fuji-<version>-macos-arm64.zip` + `.zip.sha256` สำหรับ updater
- `Fuji-<version>.dmg` สำหรับติดตั้งเอง

ตอนนี้ build แค่ arm64 (runner `macos-15`) ถ้าจะมี Intel ต้องเพิ่ม job บน runner x86_64

## Secrets ที่ต้องใส่

GitHub ▸ `mizzion-work/fuji` ▸ Settings ▸ Secrets and variables ▸ Actions ▸ New repository secret

| Secret | ค่า |
|---|---|
| `MACOS_CERTIFICATE` | ไฟล์ `.p12` ของ **Developer ID Application** certificate (รวม private key) แปลงเป็น base64: `base64 -i cert.p12 \| pbcopy` |
| `MACOS_CERTIFICATE_PASSWORD` | password ที่ตั้งตอน export `.p12` |
| `MACOS_SIGNING_IDENTITY` | ชื่อ certificate เต็ม เช่น `Developer ID Application: Your Name (ABCDE12345)` ดูได้จาก `security find-identity -v -p codesigning` |
| `APPLE_TEAM_ID` | Team ID 10 ตัว เช่น `ABCDE12345` |
| `NOTARY_KEY` | App Store Connect API key (`AuthKey_XXXX.p8`) แปลงเป็น base64 |
| `NOTARY_KEY_ID` | Key ID ของ key นั้น |
| `NOTARY_ISSUER` | Issuer ID (หน้า Users and Access ▸ Integrations ▸ App Store Connect API) |

วิธีได้มา:
- Developer ID cert: Xcode ▸ Settings ▸ Accounts ▸ Manage Certificates ▸ + ▸ Developer ID Application
  แล้ว export จาก Keychain Access เป็น `.p12`
- API key: App Store Connect ▸ Users and Access ▸ Integrations ▸ Team Keys ▸ + (role Developer พอ)
  โหลด `.p8` ได้ครั้งเดียว

`GITHUB_TOKEN` ของ workflow ใช้สร้าง release ไม่ต้องใส่เอง

## รันบนเครื่องตัวเอง

```sh
export SIGN_IDENTITY="Developer ID Application: Your Name (ABCDE12345)"
export TEAM_ID=ABCDE12345
# เลือก notarization แบบใดแบบหนึ่ง
export NOTARY_PROFILE=fuji   # จาก xcrun notarytool store-credentials fuji
sh tools/release.sh            # ได้ไฟล์ใน dist/<version>/
sh tools/release.sh --upload   # + สร้าง GitHub Release ด้วย gh
```

## ทดสอบ updater กับ repo อื่น

`FUJI_UPDATE_REPO=owner/repo` และ `FUJI_UPDATE_API=https://...` เปลี่ยนที่ updater ไปเช็คได้

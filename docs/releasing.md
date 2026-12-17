# Release และ auto-update

Fuji เช็ค update จาก GitHub Releases ของ `mizzion-work/fuji` เอง repo เป็น private
ตัว app เลยใช้ GitHub token ที่ fuji มีอยู่แล้ว (sign in GitHub ในแท็บ Pull Requests,
`GITHUB_TOKEN` หรือ git credential helper) ถ้าไม่มี token หน้า Settings จะบอกตรง ๆ

## Channel

- **Stable**: เอาแค่ release ปกติ (version ไม่มีส่วน pre-release และ release ไม่ได้ติ๊ก pre-release)
- **Beta**: เอา pre-release ด้วย เช่น `0.3.0-beta.1`

เลือกได้ที่ Settings ▸ General ▸ Updates ปิด "Check automatically" ได้ ปุ่ม "Check for Updates…"
อยู่ในเมนู Fuji และ command palette

app เช็คตอนเปิด 20 วินาที แล้วทุก 6 ชั่วโมง เจอ version ใหม่จะโหลดไว้ใน cache
(macOS `~/Library/Caches/com.mizzion-work.fuji/updates`, Linux `~/.cache/com.mizzion-work.fuji/updates`,
Windows `%LOCALAPPDATA%\com.mizzion-work.fuji\updates`) แล้วขึ้น notification "Restart to Update"

### macOS

ก่อนติดตั้ง updater ตรวจ:
1. SHA-256 ของ zip ตรงกับไฟล์ `.sha256` ใน release (ไม่มีไฟล์นี้ = ไม่ติดตั้ง)
2. `codesign --verify --deep --strict` ผ่าน, bundle id เป็น `com.mizzion-work.fuji`
3. Team ID ของ update ตรงกับ `FUJI_TEAM_ID` ที่ฝังตอน build (ถ้าไม่มี ใช้ team ที่ sign ตัวที่รันอยู่)
4. `spctl --assess` ผ่าน (notarized แล้ว)

ผ่านแล้วถึงสลับ `Fuji.app` (ตัวเก่าย้ายไปที่ staging ก่อน ถ้าพังย้ายกลับ) แล้ว relaunch
ถ้า Fuji.app อยู่ในที่ที่เขียนไม่ได้ หรือรันจาก `cargo run` จะเปิดหน้า release ให้โหลดเองแทน

### Linux และ Windows

updater ทำงานเฉพาะ build ที่มี `FUJI_RELEASE=1` ตอน build (release workflow ตั้งให้) build ธรรมดา /
`cargo run` แค่บอกว่ามี version ใหม่แล้วเปิดหน้า release ให้โหลดเอง

ตรวจ SHA-256 กับไฟล์ `.sha256` (ไม่มี = ไม่ติดตั้ง) และเช็คว่าไฟล์ใหม่เป็นโปรแกรมของ OS นี้จริง
(ELF / PE) ยังไม่มีการเช็ค signature เหมือน macOS แล้วเลือกตามวิธีที่ติดตั้งไว้:

| ติดตั้งแบบ | โหลดไฟล์ | สลับอะไร |
|---|---|---|
| AppImage (`$APPIMAGE`) | `…-linux-x86_64.AppImage` | ไฟล์ AppImage เดิม |
| แตก `.tar.gz` ไว้ในโฟลเดอร์ | `…-linux-x86_64.tar.gz` | binary `fuji` ในโฟลเดอร์นั้น |
| `.deb` (อยู่ใต้ `/usr` หรือ `/opt`) | – | ไม่สลับ บอกให้โหลด `.deb` ใหม่มาติดตั้งเอง |
| Windows (installer หรือ zip) | `…-windows-x86_64.zip` | `fuji.exe` (Windows ยอมให้ rename ไฟล์ที่กำลังรัน ตัวเก่าย้ายไป staging) |

relaunch: Linux ใช้ `/bin/sh` รอ process เก่าออกแล้วเปิดตัวใหม่, Windows ใช้ PowerShell (`Wait-Process` แล้ว `Start-Process`)

## ออก release

1. แก้ `version` ใน `Cargo.toml` (`[workspace.package]`) เช่น `0.2.0` หรือ `0.3.0-beta.1` แล้ว push
2. push tag ให้ตรง version:
   ```sh
   git tag v0.2.0 && git push origin v0.2.0
   ```
3. workflow `.github/workflows/release.yml` build 3 OS พร้อมกัน แล้ว job `publish` รวมไฟล์สร้าง GitHub Release
   ครั้งเดียว (job ไหนพัง = ไม่มี release ออก) version ที่มี `-` จะเป็น pre-release เข้า Beta เท่านั้น
   - `macos` (macos-15): build → sign → notarize → staple (`tools/release.sh`)
   - `linux` (ubuntu-22.04): `tools/release-linux.sh`
   - `windows` (windows-latest): `tools/release-windows.ps1` + Inno Setup

ไฟล์ใน release (ทุกไฟล์มี `.sha256` คู่กัน):

| ไฟล์ | ใช้ทำอะไร |
|---|---|
| `Fuji-<version>-macos-arm64.zip` | updater บน Mac |
| `Fuji-<version>.dmg` | ติดตั้งเองบน Mac |
| `Fuji-<version>-linux-x86_64.AppImage` | ไฟล์เดียวรันได้แทบทุก distro, update ตัวเองได้ |
| `Fuji-<version>-linux-x86_64.tar.gz` | โฟลเดอร์ `fuji-<version>/` มี binary + `.desktop` + icon |
| `Fuji-<version>-linux-x86_64.deb` | Debian/Ubuntu ลงที่ `/usr/bin/fuji` |
| `Fuji-<version>-windows-x86_64-setup.exe` | installer ต่อ user (ไม่ต้อง admin) ลงที่ `%LOCALAPPDATA%\Programs\Fuji`, Start menu shortcut, เลือกเพิ่ม `fuji` เข้า PATH ได้ |
| `Fuji-<version>-windows-x86_64.zip` | `fuji.exe` อย่างเดียว, updater บน Windows ใช้ไฟล์นี้ |
| `fuji-tui-<version>-macos-arm64.tar.gz` | `fuji-tui` (terminal) sign + notarize แล้ว แต่ staple ไม่ได้เพราะเป็น binary เปล่า Gatekeeper เช็ก ticket online |
| `fuji-tui-<version>-linux-x86_64.tar.gz` | `fuji-tui` binary |
| `fuji-tui-<version>-windows-x86_64.zip` | `fuji-tui.exe` (sign ถ้ามี secret ของ Windows) |

ตอนนี้ build แค่ Mac arm64, Linux x86_64, Windows x86_64 ถ้าจะเพิ่ม Intel Mac / ARM Linux / ARM Windows
ต้องเพิ่ม job บน runner นั้น (updater หาไฟล์ตามชื่อ `<os>-<arch>` เองอยู่แล้ว)

Linux build บน Ubuntu 22.04 เพื่อให้ binary ใช้ได้กับ glibc 2.35 ขึ้นไป AppImage ใส่แค่ binary ไม่ได้ bundle
library (ใช้ libxkbcommon, libxcb, libwayland, Vulkan loader, fontconfig ของเครื่อง) GitHub token เก็บใน
Secret Service (GNOME Keyring / KWallet) ถ้าเครื่องไม่มีจะจำไว้แค่ตอนเปิด app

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

## Windows code signing (ไม่บังคับ ตอนนี้ปิดอยู่)

ตอนนี้ไฟล์ Windows ไม่ได้ sign ผลคือ SmartScreen จะขึ้น "Windows protected your PC" ตอนเปิด installer
ครั้งแรก (กด More info ▸ Run anyway) และ updater ไม่ได้เช็ค signature มีแค่ SHA-256

workflow พร้อม sign แล้ว แค่ยังไม่มี secret: ถ้ามี secret ด้านล่าง job `windows` จะ sign `fuji.exe` และ
`setup.exe` ด้วย `signtool` (SHA-256 + RFC 3161 timestamp) ถ้าไม่มีก็ build แบบไม่ sign ต่อไปตามเดิม

| Secret / Variable | ค่า |
|---|---|
| `WINDOWS_CERTIFICATE` (secret) | ไฟล์ `.pfx` ของ code signing certificate (รวม private key) แปลงเป็น base64 |
| `WINDOWS_CERTIFICATE_PASSWORD` (secret) | password ของ `.pfx` |
| `WINDOWS_TIMESTAMP_URL` (variable, ไม่ใส่ก็ได้) | timestamp server ของเจ้าที่ออก cert (default `http://timestamp.digicert.com`) |

สิ่งที่ต้องรู้ก่อนซื้อ cert:
- ต้องเป็น **code signing certificate** สำหรับ Authenticode จาก CA ที่ Windows เชื่อ (เช่น DigiCert, Sectigo,
  SSL.com) ราคาประมาณหลักร้อยดอลลาร์ต่อปี ต้องยืนยันตัวตน (บุคคลหรือบริษัท)
- ตั้งแต่ปี 2023 private key ของ cert ใหม่ต้องอยู่ใน hardware (USB token / HSM / cloud signing) export เป็น
  `.pfx` ไม่ได้แล้ว แปลว่าวิธี secret `.pfx` ด้านบนใช้ได้เฉพาะ cert ที่ export ได้ ถ้าได้ cert แบบ cloud
  (เช่น SSL.com eSigner, DigiCert KeyLocker) หรือ **Azure Trusted Signing** ต้องเปลี่ยน step
  `Code signing certificate` + ฟังก์ชัน `Sign-File` ใน `tools/release-windows.ps1` ไปเรียก tool ของเจ้านั้นแทน
- Azure Trusted Signing ถูกสุด (ประมาณ $10/เดือน) แต่รับเฉพาะบางประเทศ/องค์กร ต้องเช็คก่อน
- cert ธรรมดา (OV) ไม่ได้ทำให้ SmartScreen เงียบทันที ต้องสะสม reputation จากจำนวนคนโหลดก่อน
  EV cert เคยข้ามขั้นนี้ได้ แต่ตอนนี้ Microsoft ปฏิบัติกับ OV/EV เหมือนกันแล้ว

ยังไม่มีใครสร้างหรือใส่ cert ใด ๆ ให้ repo นี้

## Linux signing

ไม่ได้ sign (AppImage และ .deb ส่วนใหญ่ก็ไม่ sign กัน) ความปลอดภัยของ update อิง SHA-256 + HTTPS + token
ของ GitHub ถ้าจะทำ apt repository จริงจังค่อยเพิ่ม GPG key ทีหลัง

## รันบนเครื่องตัวเอง

macOS:

```sh
export SIGN_IDENTITY="Developer ID Application: Your Name (ABCDE12345)"
export TEAM_ID=ABCDE12345
# เลือก notarization แบบใดแบบหนึ่ง
export NOTARY_PROFILE=fuji   # จาก xcrun notarytool store-credentials fuji
sh tools/release.sh            # ได้ไฟล์ใน dist/<version>/
sh tools/release.sh --upload   # + สร้าง GitHub Release ด้วย gh
```

Linux (ต้องมี build deps ตามใน `.github/workflows/ci.yml`, `dpkg-deb`, และ `appimagetool` ถ้าจะเอา AppImage):

```sh
APPIMAGETOOL=/path/to/appimagetool sh tools/release-linux.sh   # dist/<version>/
```

Windows (Rust MSVC + Inno Setup 6):

```powershell
pwsh tools/release-windows.ps1   # dist\<version>\
```

`tools/release.sh --upload` ยังใช้ได้บน Mac แต่สร้าง release ที่มีแค่ไฟล์ Mac ถ้าจะออกครบ 3 OS ให้ push tag

## ทดสอบ updater กับ repo อื่น

`FUJI_UPDATE_REPO=owner/repo` และ `FUJI_UPDATE_API=https://...` เปลี่ยนที่ updater ไปเช็คได้

# fuji website

เว็บของ fuji: Vite + React + Tailwind v4, prerender เป็น static HTML ตอน build (อ่านได้แม้ปิด JS)

```sh
cd site
npm install
npm run dev        # http://localhost:5173
npm run build      # ได้ static files ใน site/dist
npm run preview    # เปิด dist ดู
```

หน้า: `/` (index.html), `/download` (download/index.html), `404.html`

## ค่าที่ยังไม่ได้ตัดสินใจ

อยู่ที่เดียวคือ `src/site.config.ts`

- `siteUrl` — domain จริง (ใช้ทำ canonical / og:url) ว่างไว้ = ไม่ใส่ tag
- `downloadUrl` — ปุ่ม Download ชี้ไปไหน ว่างไว้ = ปุ่มพาไป `/download#source` พร้อมข้อความ "First release soon"
- `downloadSize` — ขนาดไฟล์ใต้ปุ่ม
- `repoUrl` — ลิงก์ GitHub สาธารณะ ว่างไว้ = ซ่อนทุกลิงก์ GitHub (repo ยัง private)

เวอร์ชันอ่านจาก `Cargo.toml` ของ workspace อัตโนมัติ

## Hosting

ยังไม่ได้ deploy ที่ไหน ถ้าใช้ Cloudflare Pages: root `site`, build `npm run build`, output `dist`

## Screenshots

`public/shots/*-light.webp` / `*-dark.webp` สลับตาม theme ของเว็บ ถ่ายจาก build บน Linux ด้วย `tools/shot.sh`

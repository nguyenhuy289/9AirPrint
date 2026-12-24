# 9AirPrint

Biến một PC Windows có gắn máy in thành máy chủ in kiểu AirPrint. Máy tính khác, iPhone, Android và Mac cùng mạng in qua nó mà không cần cài driver của hãng máy in. Một file exe, viết bằng Rust.

    Máy khách --IPP (PWG Raster / URF / JPEG)--> 9AirPrint --driver Windows sẵn có--> Máy in

## Trên máy chủ (PC gắn máy in)

1. Cài máy in vào Windows như bình thường, in thử một trang.
2. Chạy `9AirPrint.exe`, đồng ý mở tường lửa khi được hỏi. Trang máy in tự mở ra.
3. Chuột phải biểu tượng ở khay > **Khởi động cùng Windows**.
4. Nên đặt IP cố định cho máy này trên router, vì máy khách nhớ theo địa chỉ IP.

Máy in thật được chia sẻ sẵn; máy in ảo (PDF, XPS, Fax) thì không. Đổi ở menu khay > **Máy in chia sẻ**. Máy chủ phải đang bật và đã đăng nhập Windows thì các máy khác mới in được.

## Trên máy khách

- **Windows 10 (21H2 trở lên), 11:** mở `http://IP-máy-chủ:631/`, bấm **Cài đặt** ở từng máy in, hoặc tick nhiều máy rồi **Cài lên máy này** để cài một lượt, sau đó chạy file vừa tải.
- **iPhone, iPad, Android, Mac:** cùng Wi-Fi, chọn In, máy in tự hiện ra với tên máy chủ.

## Cấu hình

`%APPDATA%\9AirPrint\config.ini`: `cong` (cổng, mặc định 631, bận thì tự chuyển 8631 và ghi nhớ), `chia_se`, `khong_chia_se`. Nhật ký ở `log.txt` cùng thư mục.

## Giới hạn

- Chỉ nhận kết nối từ địa chỉ mạng nội bộ. Ai trong mạng cũng in được, không có mật khẩu; dữ liệu in đi trong LAN không mã hoá.
- Không nhận PDF trực tiếp; máy khách tự chuyển sang ảnh trang in. Không hỗ trợ cắt giấy, mở két tiền hay lệnh ESC/POS thô.
- "Đã gửi máy in" nghĩa là Windows trên máy chủ đã nhận lệnh, chưa chắc giấy đã ra.
- Windows 11 bật Windows protected print mode có thể đòi kết nối mã hoá (IPPS), bản này chưa có.

## Build

Chạy `build.bat`. Máy thiếu Rust hoặc Visual Studio Build Tools (C++) thì file này hỏi rồi tự cài bằng winget. Đẩy lên GitHub thì Actions tự build.

## Mã nguồn

`ipp.rs` thông điệp IPP, `raster.rs` giải mã trang in, `server.rs` hàng đợi và thao tác, `gdi.rs` in qua driver Windows, `http.rs` máy chủ HTTP, `mdns.rs` tự giới thiệu trong mạng, `web.rs` trang hướng dẫn và file cài, `tray.rs` biểu tượng khay.

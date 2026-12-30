> [!IMPORTANT]
> **Đây là Tasba, bản sửa đổi không chính thức của [Pilune](https://github.com/JunnDung/pilune) do JunnDung làm.** Dựa trên Pilune 0.1.6, sửa vào tháng 12/2026. Tác giả Pilune không làm và không hỗ trợ bản này. Danh sách thay đổi nằm ở đầu [README.md](README.md). Phần dưới lấy từ README của bản gốc, chỉ đổi tên và liên kết. Phim, ảnh và số đo là của Pilune, do tác giả gốc làm. Tasba chưa có bộ cài sẵn, bạn cần tự dựng.

<div align="center">

<img src="docs/mockup/assets/pilune.svg" width="96" alt="">

# Tasba

**Thanh thay taskbar cho Windows 11: nhanh và đẹp.<br>Dành cho tất cả mọi người, và có thêm nhiều đồ nghề nếu bạn viết code.**

[![License: GPL-3.0-or-later](https://img.shields.io/badge/license-GPL--3.0--or--later-e09a78)](LICENSE)
![Windows 11](https://img.shields.io/badge/Windows-11-2b7de9)
![Rust](https://img.shields.io/badge/Rust-stable-b7410e)

[Trang web của Pilune](https://junndung.github.io/pilune/vi/) · [Cài đặt](#cài-đặt) · [Tính năng](#tính-năng) · [Đóng góp](CONTRIBUTING.md) · [Plugin](docs/plugins.md) · [English](README.md)

</div>

<a href="docs/media/pilune.mp4"><img src="docs/media/pilune.avif" width="100%" alt="Phim hai phút về mọi thứ Tasba làm được: pill, lời bài hát, trả lời tin nhắn, Start, Alt+Tab, Control Center, clipboard, chụp màn hình, tệp, tập trung, quản lý tác vụ, dọn máy, đồ nghề lập trình, 48 widget, 29 plugin, chủ đề và cài đặt"></a>

<div align="center"><a href="docs/media/pilune.mp4">Xem phim có tiếng</a> (2:12)</div>

> [!NOTE]
> Tasba còn mới. Bản này đang chạy trên máy người viết nhưng chưa thử trên nhiều máy khác. Nếu gặp lỗi, bạn [báo giúp](https://github.com/quannguyen-byte/tasba/issues/new/choose) nhé. Một lệnh là taskbar Windows trở lại bất cứ lúc nào.

## Vì sao có Tasba

Taskbar Windows cho biết app nào đang mở. Tasba cho biết thêm bạn đang làm gì: bài hát và lời, hẹn giờ, cuộc họp sắp tới, tin nhắn trả lời được mà không phải rời việc đang làm. Nếu viết code, bạn còn theo dõi được agent, hạn mức AI, Git và server. Phần nào không cần thì tắt đi. App viết hoàn toàn bằng Rust, vẽ qua Direct2D và Windows.UI.Composition, không dùng Electron hay web view.

Khi dùng hằng ngày trên máy phát triển, thanh giữ **35 MB** bộ nhớ riêng lúc mới mở và **45 tới 47 MB** sau một giờ. Đo thử một phút, Tasba dùng chừng **0,1 %** CPU 16 luồng, còn trung bình từ lúc mở là 0,27 %.

## Tính năng

Mọi đoạn động dưới đây là giao diện do chính Tasba vẽ ra. Gần như mọi thứ đều tắt, dời hoặc ẩn được trong Cài đặt. Tính năng cần tài khoản hay công cụ mà máy bạn chưa có thì không hiện ra làm phiền.

|  |  |
|---|---|
| **Dùng hằng ngày** | [Thanh](#thanh) · [Pill](#pill) · [Nhạc và lời bài hát](#nhạc-và-lời-bài-hát) · [Thông báo](#thông-báo) · [Start](#start) · [Alt+Tab và bố cục cửa sổ](#alttab-và-bố-cục-cửa-sổ) · [Control Center](#control-center) · [Kho tạm](#kho-tạm) · [Chụp màn hình và ảnh](#chụp-màn-hình-và-ảnh) · [File và tải xuống](#file-và-tải-xuống) |
| **Thời gian và kế hoạch** | [Tập trung và thời gian](#tập-trung-và-thời-gian) · [Lịch, thư và gói đăng ký](#lịch-thư-và-gói-đăng-ký) |
| **Chăm sóc máy** | [Trình quản lý tác vụ](#trình-quản-lý-tác-vụ) · [Dọn máy](#dọn-máy) |
| **Theo ý bạn** | [Chủ đề và hình nền](#chủ-đề-và-hình-nền) · [Cài đặt](#cài-đặt) |
| **Đồ nghề thêm cho người viết code** | [Lập trình](#lập-trình) · [Terminal](#terminal) · [Hỏi AI](#hỏi-ai) |
| **Tiện ích và plugin** | [Đủ 48 tiện ích](#đủ-48-tiện-ích) · [Đủ 29 plugin](#đủ-29-plugin) |
| **Phím tắt, riêng tư và khôi phục** | [Phím tắt](#phím-tắt) · [Riêng tư và khôi phục](#riêng-tư-và-khôi-phục) |

### Dùng hằng ngày

#### Thanh

<img src="docs/media/bar.webp" width="100%" alt="Xem trước cửa sổ, menu của app, khay hệ thống và menu nhanh">

- Thay taskbar Windows ở bất kỳ mép nào, mỗi màn hình chọn một vị trí riêng. Ở mép giáp màn hình khác, dừng chuột ở hai pixel cuối trước khi đi qua để gọi thanh đang ẩn. Mỗi màn hình có thể chỉ hiện app của mình.
- Nổi cách mép, hoặc dính vào mép với tai thỏ như MacBook. Pill nằm trên thanh, tách riêng hoặc dời sang mép đối diện.
- App ghim và app đang mở với icon thật. Phóng to khi rê chuột, hiện tên, mỗi cửa sổ một icon, đánh dấu app không phản hồi, đổi icon tuỳ ý.
- Xem trước cửa sổ khi rê chuột. Kéo để đổi chỗ, hoặc thả app vào nhóm có tên rồi mở cả nhóm.
- Menu của app: mở cửa sổ mới, chạy quyền quản trị, mở vị trí file, ghim, ẩn, gỡ cài đặt, đóng hết cửa sổ, buộc thoát.
- Khay hệ thống riêng. Icon có thể ẩn, luôn hiện hoặc chọn bằng phím mũi tên.
- Cho biết app nào đang dùng micro hoặc camera.
- Biểu tượng Wi-Fi, âm thanh, pin và bàn phím. Bộ gõ như UniKey, EVKey, OpenKey nằm sẵn trên thanh với icon gốc của nó.
- Tự ẩn: không bao giờ, luôn luôn, khi có cửa sổ phóng to hoặc khi có cửa sổ đè lên. Có thể giữ thanh khi đang phát nhạc.
- Trong app toàn màn hình, thanh ẩn hẳn, hoặc hiện khi chạm mép 0,3 giây mà không cướp phím của game.
- Lăn chuột trên app đang phát để chỉnh âm lượng, thêm Ctrl để chỉnh độ sáng, thêm Shift để đi từng 1 %.
- Bấm đúp hoặc bấm chuột giữa vào chỗ trống để hiện desktop, mở Tác vụ, tắt tiếng, chụp màn hình, mở Start hoặc ẩn thanh.
- Đồng hồ 12 hoặc 24 giờ, có giây, thứ, âm lịch, nhiều kiểu ngày, một hoặc hai dòng.
- Nút lệnh của riêng bạn, dùng được đường dẫn dự án đang mở.

#### Pill

<img src="docs/media/pill.webp" width="100%" alt="Tin nhắn, âm lượng, tai nghe, tải xuống, agent và phiên tập trung trên pill">

<img src="docs/media/pages.webp" width="100%" alt="Mở hẹn giờ, kệ file, bố cục, việc cần làm và thời gian code từ bảng">

- Phần ở giữa thanh. Pill hiện giờ, nhạc, hẹn giờ, tải xuống, agent đang chờ bạn, âm lượng vừa đổi và thông báo mới.
- Rê chuột hoặc bấm để mở bảng. Lăn chuột, kéo, dùng phím mũi tên hoặc dấu chấm để sang trang.
- Tự sắp trang: thêm, đổi tên, xoá trang, kéo ô giữa các trang, chọn trong mọi tiện ích và plugin.
- Thả file vào pill để cất lên kệ.
- Gõ “khám răng 15:00” để thêm sự kiện, gõ câu khác để thêm việc cần làm.

#### Nhạc và lời bài hát

<img src="docs/media/lyrics.webp" width="100%" alt="Lời bài hát sáng từng chữ trên bìa động">

<img src="docs/media/music.webp" width="100%" alt="Nhạc trong bảng chính, màu theo bìa">

- Bìa, tên bài, tiến độ và nút điều khiển cho mọi app báo nhạc với Windows, kể cả trình duyệt.
- Màu lấy theo bìa và sóng nhạc chuyển động.
- Lời đồng bộ từ LRCLIB, sáng từng chữ, trên pill hoặc cả trang. Bài chỉ có giờ theo dòng thì giờ từng chữ là ước lượng.
- Kéo để cuộn lời, theo lại bài hát, chép một dòng hoặc cả bài.
- Có thể bật bìa động của Apple Music, ba mức chất lượng, lưu sẵn trên máy.
- Nhạc đang phát vẫn giữ chỗ trên pill khi có video chạy ở nơi khác.

#### Thông báo

<img src="docs/media/notifications.webp" width="100%" alt="Trả lời tin nhắn ngay từ pill">

- Thông báo của Windows hiện trên pill. Bảng ở góc màn hình được ẩn khi Tasba chạy và trả lại khi Tasba tắt.
- Mở thông báo để trả lời, chọn mục hoặc bấm nút của chính app đó. Cuộc gọi, báo thức và lời nhắc ở lại tới khi bạn xử lý.
- Danh sách thông báo gần đây, bỏ từng cái, xoá hết, chặn app, đặt thời gian hiện từ 3 tới 15 giây. Bấm giữ một thông báo để chọn nhiều cái, rồi đánh dấu đã đọc hoặc xoá.
- Chế độ yên lặng, và tiện ích Tin nhắn cho Zalo, Messenger, WhatsApp, Telegram cùng các app chat khác, kèm số tin chưa đọc.

#### Start

<img src="docs/media/start.webp" width="100%" alt="Tìm kiếm, tính toán và thêm sự kiện trong Start">

- Mở bằng phím Windows, gõ được ngay. Tìm app, dự án, file, game Steam, cài đặt Windows, cài đặt Tasba và tiện ích. Không cần gõ dấu.
- Trang đầu có app đã ghim, dự án kèm trạng thái Git và file gần đây. Danh sách mọi app nhảy được theo chữ cái.
- Phần chi tiết cạnh kết quả có sẵn việc cần làm: chạy quyền quản trị, mở vị trí file, ghim, ẩn, gỡ cài đặt, mở bằng VS Code, T3 Code hoặc terminal.
- Gõ để làm luôn:
  - phép tính
  - hẹn giờ hoặc phiên tập trung, bằng số phút
  - cổng trên máy, để mở trong trình duyệt
  - sự kiện lịch hoặc việc cần làm
  - `!g`, `!b`, `!ddg`, `!cc`, `!q`, `!k` hoặc tiền tố của bạn để tìm trên web
  - câu hỏi cho AI
- Ngủ, khởi động lại và tắt máy, bấm lần hai để xác nhận.

#### Alt+Tab và bố cục cửa sổ

<img src="docs/media/switcher.webp" width="100%" alt="Chuyển cửa sổ và gõ để lọc">

- Ảnh xem trước của cửa sổ trong bảng ở mép trên. Gõ để lọc, bấm 1–9 để nhảy, Delete để đóng.
- Bấm nhanh thì chuyển thẳng, không vẽ bảng. Độ trễ chỉnh được.
- Hiện cửa sổ của mọi màn hình hoặc chỉ màn hình có chuột.
- Xếp cửa sổ thành hai cột, ba cột, một lớn hai nhỏ hoặc lưới. Lưu vị trí với một cái tên rồi mở lại.

#### Control Center

<img src="docs/media/control.webp" width="100%" alt="Âm lượng, Wi-Fi, Bluetooth, âm thanh và màn hình">

- **Wi-Fi:** quét, kết nối, ngắt, xem hoặc chép mật khẩu, cường độ sóng, kênh, tốc độ, địa chỉ IP và MAC.
- **Bluetooth:** quét, ghép đôi bằng mã hoặc PIN, kết nối, ngắt, quên thiết bị.
- **Công tắc:** máy bay, yên lặng, ánh sáng đêm, nền tối.
- **Giữ máy thức:** một giờ, tới khi bạn tắt, hoặc tới khi agent làm xong.
- **Màn hình:** nhân đôi, mở rộng hoặc chỉ một màn hình. Độ sáng từng màn hình, kể cả màn hình ngoài có hỗ trợ. Đổi tần số quét mà không xác nhận thì tự trở lại.
- **Âm thanh:** loa đang dùng, âm lượng từng app, tắt micro và chỉnh độ nhạy.
- **Nguồn điện:** tiết kiệm, cân bằng, hiệu năng, và mọi gói nguồn của Windows.
- **Pin** của máy và của chuột, bàn phím, tai nghe, tay cầm đang kết nối.
- Chụp màn hình, kho tạm, cài đặt, khoá, ngủ và tắt máy.

#### Kho tạm

<img src="docs/media/clipboard.webp" width="100%" alt="Tìm, lọc, xem trước và định dạng thứ vừa chép">

- Win+V mở 30 thứ vừa chép: chữ, mã, lệnh, liên kết, màu, ảnh và file.
- Tìm, lọc theo loại, xem trước bằng phím cách, dán bằng phím 1–9. Tối đa 50 mục chữ đã ghim được lưu có mã hoá.
- Sửa chữ trước khi dán: định dạng hoặc thu gọn JSON, Base64, mã hoá URL, bỏ khoảng trắng thừa, đổi hoa thường, sắp dòng, bỏ dòng trùng.

#### Chụp màn hình và ảnh

<img src="docs/media/screenshots.webp" width="100%" alt="Chọn một vùng rồi vẽ lên">

- Dùng Print Screen, phím tắt riêng hoặc nút bấm. Kéo một vùng, bấm một cửa sổ hoặc chụp cả màn hình.
- Mũi tên, khung, bút, chữ, số thứ tự, làm mờ ô vuông và bút dạ quang, có hoàn tác và làm lại.
- Chụp cuộn: chọn một vùng rồi lăn chuột, Tasba ghép thành một ảnh dài.
- Lấy chữ trong ảnh bằng OCR của Windows. Có thể bật đặt tên file theo nội dung.
- Lịch sử 20 ảnh gần nhất. Thu nhỏ hoặc đổi sang JPEG, PNG, không kèm dữ liệu GPS.

#### File và tải xuống

<img src="docs/media/files.webp" width="100%" alt="Sắp xếp thư mục Tải xuống và theo dõi lượt tải">

- **Kệ file:** thả file vào pill rồi kéo ra sau, từng file hoặc nhiều file cùng lúc. Nhấn phím cách để xem nhanh ảnh, văn bản, PDF và video. Chỉ lưu đường dẫn, file bị đổi tên hay chuyển chỗ vẫn tìm được.
- **Sắp xếp file:** luật theo loại, tên, tuổi, dung lượng và trang đã tải file về. Có mẫu theo loại hoặc theo tháng. Xem trước khi chuyển, tự xếp file mới, hoàn tác, và khôi phục nếu lần trước bị ngắt giữa chừng.
- **Tải xuống:** nhiều kết nối cho mỗi file, tạm dừng và nối tiếp. Liên kết magnet và torrent chuyển cho hyperdownload khi app đó đang chạy. Lượt tải của trình duyệt hiện trên pill.

### Thời gian và kế hoạch

#### Tập trung và thời gian

<img src="docs/media/focus.webp" width="100%" alt="Bắt đầu một phiên tập trung">

- Tập trung 15, 25, 50 phút hoặc số phút tuỳ ý, gắn với một việc. Có thể bật nghỉ 5 phút, hoặc 15 phút sau bốn phiên.
- Thu nhỏ app và trang web trong danh sách của bạn khi phiên đang chạy. Cho dùng lại năm phút ngay từ pill. Biểu đồ bảy ngày.
- Hẹn giờ, bấm giờ có vòng, đếm ngược tới một ngày, giờ thế giới, nhắc nghỉ mắt, thời gian dùng máy, và ngày, tháng, năm đã qua bao nhiêu.
- **Nhắc lời:** kịch bản cuộn dưới webcam, chỉnh tốc độ, có thể dừng khi bạn ngừng nói và ẩn khi chia sẻ màn hình.

#### Lịch, thư và gói đăng ký

<img src="docs/media/planning.webp" width="100%" alt="Lịch, thư, gói đăng ký, việc cần làm và ghi chú">

- **Lịch** từ Google, Outlook hoặc bất kỳ liên kết ICS nào, có âm lịch. Hai lần nhắc và nút Tham gia cho cuộc họp trực tuyến.
- **Thư:** số thư chưa đọc, người gửi và tiêu đề của nhiều tài khoản. Dùng được mật khẩu ứng dụng và tự tìm máy chủ IMAP. Đăng nhập Google và Microsoft qua trình duyệt cần [đăng ký ứng dụng](docs/mail-sign-in.md).
- **Gói đăng ký:** nhắc gia hạn và hết hạn dùng thử, tổng tháng và năm theo từng loại tiền.

### Chăm sóc máy

#### Trình quản lý tác vụ

<img src="docs/media/taskmgr.webp" width="100%" alt="Tiến trình, hiệu năng, lịch sử, kết nối và khởi động">

- Có thể mở bằng Ctrl+Shift+Esc thay cho bản của Windows.
- **Tiến trình:** xem theo nhóm, theo cây hoặc phẳng. Tìm theo tên, PID, đường dẫn hoặc `:cổng`. Có chữ ký số, dòng lệnh, tiến trình cha, luồng, cổng đang mở, độ ưu tiên và chế độ tiết kiệm. Kết thúc một, nhiều hoặc cả cây, và từ chối kết thúc tiến trình mà Windows cần.
- Cảnh báo khi một tiến trình cứ mở thêm handle.
- **Hiệu năng:** CPU có phân biệt nhân mạnh và nhân tiết kiệm, bộ nhớ, ổ đĩa, mạng và GPU.
- **Lịch sử:** tối đa 30 ngày, đánh dấu lúc ngủ và tắt máy. Bấm một điểm để xem năm app dùng nhiều nhất.
- **Kết nối:** TCP và UDP, kèm tiến trình đứng sau.
- **Khởi động:** bật, tắt, xoá mục, và dọn các mục đã mất file.

#### Dọn máy

<img src="docs/media/cleanup.webp" width="100%" alt="Quét, chọn và dọn">

- Quét file tạm, ảnh thu nhỏ, bộ đệm shader, báo cáo lỗi, bộ đệm trình duyệt và app, thùng rác, bản cập nhật Windows cũ.
- Tìm bộ đệm của npm, pnpm, Yarn, Bun, pip, uv, Cargo, Go, Gradle, và thư mục build của dự án lâu không đụng tới.
- Nói rõ từng nhóm là an toàn, phải tải lại hay mất hẳn. Không xoá gì trước khi bạn bấm hai lần.
- **Dọn RAM:** chọn từng vùng, hoặc tự dọn khi quá 90 %. Lần tự dọn bỏ qua các vùng có thể gây khựng.

### Theo ý bạn

#### Chủ đề và hình nền

<img src="docs/media/themes.webp" width="100%" alt="Màu đổi theo hình nền, rồi tới năm chủ đề">

- Màu theo hình nền, 16 chủ đề có sẵn, hoặc 1.276 chủ đề trong kho, có Catppuccin, Nord, Dracula và Tokyo Night.
- Khi Wallpaper Engine là màn hình nền, Tasba lấy màu và ảnh xem trước hình nền theo wallpaper đang chạy trên từng màn hình.
- Chọn giao diện tối, sáng hoặc theo Windows. Nền theo hình nền, đậm màu, kính mờ, kính lỏng hoặc màu đơn. Tự chọn màu nhấn và màu nền, Tasba giữ độ tương phản cho dễ đọc.
- Chỉnh độ bo góc, viền, bóng, khoảng cách mép, chiều cao thanh, cỡ icon, cỡ và độ đậm của chữ, kiểu và tốc độ chuyển động.
- Tìm **Khoảng cách biểu tượng** trong Cài đặt để chỉnh khoảng cách giữa các ứng dụng từ 6 đến 18 px (mặc định 9 px). Thanh cập nhật ngay khi kéo. Với icon 16 px, khoảng cách tối thiểu là 12 px để mỗi nút rộng ít nhất 28 px.
- Lưu chủ đề, hoặc chia sẻ bằng một mã `pilune-1:` ngắn.
- Hình nền riêng cho từng màn hình, từ tranh miễn bản quyền của Bảo tàng Nghệ thuật Cleveland, Wallhaven hoặc thư mục của bạn.

#### Cài đặt

<img src="docs/media/settings.webp" width="100%" alt="Đi qua các mục Cài đặt và tìm “hide bar”">

- Trang Tổng quan có hình màn hình thu nhỏ: bấm vào phần nào là tới chỗ chỉnh phần đó. Ô tìm hiểu cả những câu như “ẩn thanh”.
- Mục đã đổi có dấu riêng. Đặt lại một trang rồi hoàn tác được, hoặc đặt lại tất cả sau khi sao lưu.
- Xuất và nhập file `.pilune`, không kèm địa chỉ thư, đường dẫn riêng hay khoá.
- Có bản mới thì tải ở nền và cài khi Tasba mở lần sau. Tắt được trong Cài đặt → Hệ thống → Cập nhật và giới thiệu.
- Tiếng Anh và tiếng Việt.

### Đồ nghề thêm cho người viết code

#### Lập trình

<img src="docs/media/coding.webp" width="100%" alt="Git, GitHub, hạn mức AI, máy và cổng dev từ thanh">

<img src="docs/media/agents.webp" width="100%" alt="Agent chờ duyệt, rồi làm xong">

- **Agent:** các agent đang chạy trong T3 Code, agent nào chờ duyệt hoặc chờ trả lời. Tasba báo khi có agent làm xong và mở đúng thread của nó.
- **Hạn mức AI:** hạn mức 5 giờ và theo tuần của Claude, Codex, Antigravity, thêm Cursor và Command Code nếu bạn bật, nhiều tài khoản, kèm giờ đặt lại và dự đoán có đủ dùng hay không.
- **Dự án:** nhánh, file chưa commit, commit chưa đẩy. Mở bằng VS Code, T3 Code hoặc terminal.
- **GitHub:** pull request, yêu cầu review, kiểm tra tự động và lưới đóng góp, qua lệnh `gh` bạn đã đăng nhập.
- **Cổng dev và Docker:** cái gì đang nghe ở cổng nào. Mở, dừng, chạy và dừng container.
- **Server:** kiểm tra các địa chỉ của bạn mỗi phút, kèm thời gian phản hồi.
- **Thời gian code** theo trình soạn thảo và theo ngày.
- **Đồ nghề:** JSON, Base64, mã hoá URL, băm, UUID, giờ Unix, hệ cơ số, chữ và JWT.
- **Lấy màu:** HEX, RGB, HSL, OKLCH và độ tương phản, từ bất kỳ đâu trên màn hình.

#### Terminal

<img src="docs/media/terminal.webp" width="100%" alt="Chạy lệnh trong terminal thả xuống">

- Win+` thả terminal xuống từ thanh. Phiên vẫn chạy khi đã ẩn.
- Tab PowerShell, Command Prompt, Git Bash và WSL. Ctrl+Shift+A mở tab quyền quản trị.
- Tab cho biết lệnh đang chạy, đang chờ hay đã xong.
- Hỏi lại trước khi dán nhiều dòng. Chỉnh được shell, chiều cao và cỡ chữ.

#### Hỏi AI

<img src="docs/media/chat.webp" width="100%" alt="Đặt câu hỏi và đọc câu trả lời">

- Alt+C mở khung trò chuyện dùng Claude Code, Codex hoặc khoá API của bạn. Mỗi công cụ nhớ một model riêng.
- Claude Code có thể đọc tệp, dùng web, sửa tệp, chạy lệnh hoặc gọi máy chủ MCP của bạn. Tất cả đều tắt cho tới khi bạn bật.
- Hiện được Markdown, mã và công thức toán. Nội dung chỉ nằm trong bộ nhớ và mất khi thoát Tasba.

### Tiện ích và plugin

#### Đủ 48 tiện ích

<img src="docs/media/widgets-time.webp" width="100%" alt="Tiện ích thời gian và thời tiết">

<img src="docs/media/widgets-work.webp" width="100%" alt="Tiện ích công việc và trực tuyến">

<img src="docs/media/widgets-pc.webp" width="100%" alt="Tiện ích máy">

<img src="docs/media/widgets-code.webp" width="100%" alt="Tiện ích lập trình">

Tiện ích đặt được trên thanh, trong pill hoặc cả hai. Bốn mục có dấu * chỉ nằm trong pill.

| Nhóm | Tiện ích |
|---|---|
| Lập trình | Dự án, Hạn mức AI, GitHub, Cổng dev, Server, Thời gian code, Đồ nghề, Lấy màu, Agent* |
| Máy | Máy tính, Mạng, Độ trễ, Dọn máy, Ổ đĩa, Thùng rác, Pin, Pin thiết bị, Máy chạy được, Thời gian dùng máy, Nút nhanh |
| Thời gian | Gói đăng ký, Lịch, Giờ thế giới, Hẹn giờ, Tập trung, Bấm giờ, Đếm ngược, Nghỉ mắt, Ngày tháng năm |
| Thời tiết | Thời tiết, Không khí, Mặt trời, Mặt trăng |
| Công việc | Hình nền, Ứng dụng, Việc cần làm, Nhắc lời, Ghi chú, Kho tạm, Kệ file, Sắp xếp file, Ảnh chụp, Tải xuống, Đổi đơn vị, Mỗi ngày một câu, Nhạc đang phát*, Thông báo*, Bố cục* |
| Trực tuyến | Tỷ giá, Tin tức, Thư, Tin nhắn |

#### Đủ 29 plugin

<img src="docs/media/plugins.webp" width="100%" alt="Mọi plugin có sẵn">

| Loại | Plugin |
|---|---|
| Thanh toán và bán hàng | Stripe, Paddle, Lemon Squeezy, Gumroad, Polar, Dodo Payments, Shopify |
| Trang web và lượt truy cập | Google Analytics, Search Console, Plausible, DataFast, Dub |
| Làm và chạy phần mềm | Vercel, Supabase, Sentry, Linear, Resend, Tình trạng dịch vụ |
| Gói thư viện | npm, crates.io, PyPI |
| Số dư AI | OpenRouter, DeepSeek |
| Người theo dõi | YouTube, X, Instagram |
| Thị trường và luyện tập | Chứng khoán, Tiền số, LeetCode |

Dịch vụ nào hỗ trợ thì có đăng nhập qua trình duyệt, hoặc dùng luôn công cụ dòng lệnh chính thức mà bạn đã đăng nhập. Dịch vụ còn lại dùng khoá, được kiểm tra trước khi lưu. Xem [cách thiết lập từng plugin và cách tự viết](docs/plugins.md) bằng một file TOML.

### Phím tắt, riêng tư và khôi phục

#### Phím tắt

| Phím | Việc |
|---|---|
| Win | Start |
| Win+S, Win+Q | Tìm kiếm |
| Win+A | Control Center |
| Win+N | Thông báo |
| Win+V | Kho tạm |
| Win+B | Khay hệ thống |
| Win+X | Menu nhanh |
| Win+1…9 | Mở hoặc chuyển tới app. Thêm Shift để mở cửa sổ mới |
| Win+` | Terminal |
| Alt+Tab | Chuyển cửa sổ |
| Alt+C | Hỏi AI |
| Ctrl+Shift+Esc | Trình quản lý tác vụ |
| Print Screen | Chụp màn hình |
| Phím âm lượng | Âm lượng trên pill |

Phím nào cũng trả lại cho Windows được trong Cài đặt → Start, cửa sổ và phím → Phím tắt. Có thể chặn riêng phím Windows trong game toàn màn hình.

#### Riêng tư và khôi phục

- Không gửi dữ liệu đo đạc, không cần tài khoản Tasba. Cài đặt → Hệ thống → Riêng tư và dữ liệu liệt kê mọi địa chỉ mà cấu hình hiện tại kết nối tới. Chi tiết trong [PRIVACY.md](PRIVACY.md).
- Khoá và mật khẩu nằm trong Windows Credential Manager.
- Quyền quản trị là tuỳ chọn. Một trợ thủ, đồng ý một lần, lo phím tắt trong app quyền cao và dọn RAM sâu hơn. Chi tiết trong [SECURITY.md](SECURITY.md).
- Một tiến trình thứ hai trông chừng thanh. Nếu thanh tắt đột ngột, taskbar Windows hiện lại và Tasba tự mở lại.
- `tasba.exe --restore` trả lại taskbar Windows bất cứ lúc nào.

### Về các ảnh ở đây

Mọi bảng trong ảnh do chính bộ vẽ của Tasba vẽ ra, và một [bài thử](crates/app/tests/readme/mod.rs) chạy đúng mã của app để tới từng bảng. Sau đó một đoạn mã ghép các khung thành hình động, thêm màn hình phía sau, con trỏ, gợi ý phím và chuyển cảnh, nên đây không phải video quay màn hình. Phim ở đầu trang cũng dựng như vậy, nhạc nền được viết bằng mã riêng cho dự án. Hình bên trong ô xem trước cửa sổ là hình minh hoạ. Thời tiết, không khí, giờ mặt trời, tỷ giá, tin tức, npm, crates.io, PyPI, tiền số và tình trạng dịch vụ là số thật, công khai, lấy cuối tháng 12/2026, với địa điểm là London. Phần nào có thể là chuyện riêng thì dùng dữ liệu mẫu: thông báo, thư, dự án, tiến trình, mạng và số liệu kinh doanh.

Bài hát là thật: *Blinding Lights* của The Weeknd và *Kill Bill* của SZA, bìa lấy từ kho iTunes. Bìa thuộc về chủ sở hữu, chỉ dùng để minh hoạ trình phát nhạc. Lời lấy từ LRCLIB. Lời có bản quyền nên trong ảnh chỉ để rõ câu đang hát, các câu khác được làm mờ. Trong app thì hiện đủ. Bìa động là bản Apple Music cung cấp cho album này.

## Cài đặt

Tasba hỗ trợ chính thức Windows 11 (x64). Tải `Tasba-Setup.exe` ở [trang phát hành](https://github.com/quannguyen-byte/tasba/releases/latest), hoặc [tự dựng](#dựng-từ-mã-nguồn) rồi chạy `tools\package.ps1`. File chưa có chữ ký số nên Windows có thể cảnh báo. Bộ cài chỉ cài cho người dùng hiện tại, không cần quyền quản trị, hiện ngay khi bạn đăng nhập Windows và tự cập nhật từ GitHub Releases. Bộ cài chưa có chữ ký số nên SmartScreen có thể cảnh báo. Hãy so mã SHA-256 trên trang phát hành trước khi chạy.

**Windows 10 22H2 (x64, build 19045) đang được thử nghiệm.** Tasba dùng nền đặc thay cho kính mờ và mở Cài đặt Windows khi bạn chọn Yên lặng hoặc Ánh sáng đêm. Một số trang chỉ có trên Windows 11 được ẩn khỏi tìm kiếm. Chưa xác nhận hoạt động của bộ cài, khay hệ thống và khả năng khôi phục taskbar trên máy Windows 10 thật.

**Muốn lấy lại taskbar Windows**, chạy lệnh này trong PowerShell, hoặc gỡ Tasba trong Cài đặt Windows → Ứng dụng:

```powershell
& "$env:LOCALAPPDATA\Programs\Tasba\tasba.exe" --restore
```

Tasba không gửi dữ liệu đo đạc. [PRIVACY.md](PRIVACY.md) liệt kê mọi kết nối của từng tính năng, [SECURITY.md](SECURITY.md) giải thích trợ thủ quyền quản trị tuỳ chọn.

## Dựng từ mã nguồn

Cài Rust stable (MSVC), Visual Studio Build Tools với *Desktop development with C++* và Windows SDK, rồi chạy:

```powershell
git clone https://github.com/quannguyen-byte/tasba
cd tasba
cargo build --locked --release -p pilune -p pilune-clean
.\target\release\tasba.exe            # mở
.\target\release\tasba.exe --restore  # tắt và trả lại taskbar
```

`.\tools\package.ps1` dựng bộ cài.

## Đóng góp

Lúc này, báo lỗi từ máy khác là giúp nhiều nhất, nhất là máy có màn hình lạ, tỉ lệ phóng khác, laptop hoặc bản Windows khác. Muốn viết mã thì chọn một [việc dễ bắt đầu](https://github.com/quannguyen-byte/tasba/issues?q=is%3Aissue+is%3Aopen+label%3A%22good+first+issue%22), đọc [CONTRIBUTING.md](CONTRIBUTING.md) và [cấu trúc dự án](docs/architecture.md). Viết tiếng Việt hay tiếng Anh đều được.

### Sắp tới

- Thử trên nhiều máy, màn hình và bản Windows hơn
- Bộ cài có chữ ký số
- Hình nền động
- Mỗi bản dùng ít bộ nhớ và CPU hơn

Việc đang mở nằm trong [issues](https://github.com/quannguyen-byte/tasba/issues). Thay đổi của từng bản nằm trong [changelog](CHANGELOG.md).

## Giấy phép và ghi công

Tasba dùng giấy phép [GPL-3.0-or-later](LICENSE). Xem [giấy phép bên thứ ba](THIRD-PARTY-NOTICES.md) và [nguồn hình](docs/mockup/assets/LICENSES.md). Tranh nền là *View of Schroon Mountain* của Thomas Cole (1838), Bảo tàng Nghệ thuật Cleveland, CC0. Tên và logo sản phẩm thuộc về chủ sở hữu, chỉ dùng để nhận biết, không hàm ý hợp tác hay chứng thực.

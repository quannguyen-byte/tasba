# Privacy

Focus keeps the block list and up to 90 days of start times, elapsed seconds and optional task names in local state.json. Clear it in Settings → Apps. During a session with site rules, a local helper checks the foreground browser address bar on activation or title changes. It skips unreadable addresses. No addresses or window titles are logged or sent over the network.

Tasba has no telemetry and no account of its own. Settings stay in `%APPDATA%\Tasba`, logs and caches in `%LOCALAPPDATA%\Tasba`, and passwords and API keys in Windows Credential Manager.

Subscriptions, prices, notes and reminder dates stay in local `state.json`. They are excluded from configuration exports. Logos are bundled. Never enter card numbers or passwords.

Tasba reads Windows notification text, actions and input definitions locally. Notification content and drafts stay in memory and are never logged by Tasba. When you select an action, Tasba can pass the response to the sending app or ask Windows to open a URI. The app or URI handler may send data over the network. A successful handoff does not confirm message delivery.

Tasba stores app IDs and prior banner preferences in local `banner.json` for restoration. It remembers app IDs with unsupported call controls in `banner.calls.json` so Windows can show their banners.

## Browser profiles

Tasba uses the window's app ID, profile directory and local icon path to match browser windows and pins. For pinned profiles it keeps the app ID, executable and icon path in local `browser-pins.json` so it can reopen the same profile after a restart. It never runs a command supplied by a window.

When profile icons are enabled, Tasba reads only profile directory keys and display names from `profile.info_cache` in Chromium's local `Local State` file and loads the profile icon or picture under the user's `User Data` folder. Names and pictures stay in memory and are never logged or sent. This feature does not read browsing history, cookies, passwords, email fields or tokens.

## What leaves the PC

Meeting links open only on request. Reset keeps personal files and previous settings backups. Credential deletion is separate and irreversible.

Local OCR can put private text into filenames. Review names before sharing.

Windows processes images locally. New files omit GPS metadata and stay beside the original or in Downloads for clipboard images.

Scripts stay in local scripts.json. Capture exclusion is requested by default and depends on Windows and the recording tool. Optional pause detection reads only the default microphone peak level during playback. No audio is saved or transcribed.

Network activity depends on the features and accounts in use. Servers can see your IP address. Requests can include the following data.

- An installed copy asks GitHub for the latest release once a day and downloads the installer when there is a new one. The request holds nothing about you. Turn it off in Settings → About.
- Weather and air quality send city queries or coordinates to Open-Meteo. Public IP lookup uses ipwho.is, latency checks ping 1.1.1.1, and exchange rates use the currency API on jsDelivr.
- Music lookup sends track, artist, album or duration to Apple Music/iTunes and LRCLIB. Wallpaper requests go to the Cleveland Museum of Art and Wallhaven, including their image hosts.
- News and calendars fetch configured RSS/Atom and ICS URLs. Site checks, web searches and downloads contact the selected destinations. Search terms go to the selected engine. Hyperdownload can receive download links and torrents locally.
- Mail uses your browser for Google or Microsoft sign-in when configured. Gmail API or Microsoft Graph receives an access token. Tasba keeps access tokens in memory and stores refresh tokens or IMAP passwords in Windows Credential Manager. Removing a Google sign-in also requests revocation. Account addresses and server names are in local settings.
- For other accounts, automatic discovery uses the domain alone in HTTPS and DNS requests. The login and password go to the selected IMAP server over verified TLS. Tasba checks the Inbox on setup and normally every five minutes while the widget is active. It keeps counts and up to eight unread previews per account in memory (sender, subject and date), without fetching message bodies or marking messages read.
- GitHub CLI requests pull requests and checks for repositories. Usage integrations invoke local tools such as Claude Code, Codex, Antigravity or T3 Code. Cursor and Command Code usage is off by default. When you turn one on in Settings → AI and GitHub, Tasba reads that app’s sign-in file on this PC (`%APPDATA%\Cursor\auth.json` or `auth.dpapi`, and `%USERPROFILE%\.commandcode\auth.json`) only long enough to call that provider’s usage API; tokens are not logged or stored. Chat passes conversation content to the selected CLI or HTTPS API. Each tool may contact its own provider. Claude Code file reading, web access, editing and commands start off. Enabled tools can send file contents and searches outside the PC. The working folder is a starting point, not a sandbox. Commands run with your access.
- MCP starts off. Selecting a profile permits Claude Code to contact its HTTPS servers and use their tools without further confirmation. Tasba stores names, public URLs, profile membership and header names in chat-mcp.toml. Header values go into Windows Credential Manager and the Claude child environment. Do not put keys in URLs. Import reads Claude Code, Cursor and Command Code settings only on request and never edits them.
- Plugins send configured fields, API credentials and queries to their endpoints. Sign-in can contact OAuth providers, including Google. Bundled integrations include Stripe, Polar, Lemon Squeezy, Gumroad, Paddle, Dodo Payments, Shopify, Linear, Vercel, Sentry, Supabase, Resend, Plausible, DataFast, Dub, Instagram, X, Google Analytics, Search Console, YouTube, npm, crates.io, PyPI/PyPI Stats, LeetCode, DeepSeek, OpenRouter, CoinGecko and Twelve Data. Status checks query GitHub, Claude, OpenAI, Cloudflare, npm, Vercel and Supabase. Review [plugin definitions](crates/platform/plugin) before enabling them. Custom plugins can run commands or call MCP servers.

## Tiếng Việt

Tập trung lưu danh sách chặn và tối đa 90 ngày lịch sử trong state.json trên máy, gồm lúc bắt đầu, số giây thực tế và tên việc nếu có. Xoá lịch sử trong Cài đặt → Ứng dụng. Khi có quy tắc chặn trang trong phiên, tiến trình phụ chỉ kiểm tra thanh địa chỉ khi trình duyệt ra trước hoặc đổi tiêu đề. Không đọc được thì bỏ qua. Địa chỉ và tiêu đề cửa sổ không được ghi nhật ký hay gửi qua mạng.

Gói đăng ký, số tiền, ghi chú và mốc đã nhắc lưu trong `state.json` trên máy, không đi kèm cấu hình xuất. Logo có sẵn trong ứng dụng. Không nhập số thẻ hoặc mật khẩu.

Liên kết họp chỉ mở khi bấm. Đặt lại vẫn giữ file cá nhân và bản sao cấu hình. Xoá khoá là lựa chọn riêng, không thể hoàn tác.

OCR trên máy có thể đưa chữ riêng tư vào tên ảnh. Kiểm tra tên trước khi chia sẻ.

Windows xử lý ảnh trên máy. Bản mới bỏ dữ liệu GPS, lưu cạnh bản gốc hoặc trong Tải xuống với ảnh clipboard.

Kịch bản lưu trên máy trong scripts.json. Mặc định Tasba yêu cầu Windows ẩn khung khi chia sẻ, hiệu quả tùy phần mềm ghi hình. Nếu bật tự dừng, Tasba chỉ đọc mức âm lượng micro mặc định khi phát, không lưu âm thanh hay nhận diện lời nói.

Tasba không gửi dữ liệu đo đạc và không có tài khoản riêng. Cài đặt nằm trong `%APPDATA%\Tasba`, nhật ký và bộ nhớ đệm trong `%LOCALAPPDATA%\Tasba`, mật khẩu và khoá API trong Windows Credential Manager.

Kết nối phụ thuộc vào tính năng và tài khoản đang dùng. Máy chủ có thể thấy địa chỉ IP của bạn.

- Bản đã cài hỏi GitHub về bản phát hành mới nhất mỗi ngày một lần và tải bộ cài khi có bản mới. Yêu cầu không chứa gì về bạn. Tắt trong Cài đặt → Giới thiệu.
- Thời tiết và chất lượng không khí gửi tên nơi tìm kiếm hoặc toạ độ đến Open-Meteo. Tra IP ngoài dùng ipwho.is, đo độ trễ gửi ping đến 1.1.1.1, tỷ giá lấy từ API tiền tệ trên jsDelivr.
- Tra nhạc gửi tên bài, nghệ sĩ, album hoặc thời lượng đến Apple Music/iTunes và LRCLIB. Hình nền lấy từ Bảo tàng Nghệ thuật Cleveland, Wallhaven và máy chủ ảnh của họ.
- Tin và lịch truy cập URL RSS/Atom và ICS đã chọn. Theo dõi trang web, tìm kiếm và tải file kết nối tới đích bạn chọn. Công cụ tìm kiếm nhận từ khoá. Hyperdownload trên máy có thể nhận liên kết và torrent.
- Thư mở trình duyệt để đăng nhập Google hoặc Microsoft khi đã cấu hình. Gmail API hoặc Microsoft Graph nhận mã truy cập. Tasba giữ mã truy cập trong RAM, lưu mã làm mới hoặc mật khẩu IMAP trong Windows Credential Manager. Khi gỡ hòm thư đăng nhập bằng Google, Tasba cũng yêu cầu Google thu hồi quyền. Địa chỉ hòm thư và tên máy chủ nằm trong cấu hình trên máy.
- Với hòm thư khác, Tasba chỉ dùng tên miền khi dò máy chủ qua HTTPS và DNS. Địa chỉ và mật khẩu được gửi đến máy chủ IMAP đã chọn qua TLS có kiểm tra chứng chỉ. Tasba kiểm tra hộp thư đến khi thêm và thường mỗi 5 phút khi tiện ích hoạt động. Số thư và thông tin tối đa 8 thư chưa đọc mỗi hòm (người gửi, tiêu đề và ngày) chỉ nằm trong RAM. Tasba không tải nội dung hay đánh dấu đã đọc.
- GitHub CLI hỏi thông tin PR và kiểm tra CI theo kho. Tính năng hạn mức gọi công cụ trên máy như Claude Code, Codex, Antigravity hoặc T3 Code. Hạn mức Cursor và Command Code mặc định tắt. Khi bạn bật từng mục trong Cài đặt → AI và GitHub, Tasba mới đọc tệp đăng nhập của app đó trên máy (`%APPDATA%\Cursor\auth.json` hoặc `auth.dpapi`, và `%USERPROFILE%\.commandcode\auth.json`) chỉ đủ để hỏi API hạn mức của từng dịch vụ; mã không được ghi nhật ký hay lưu lại. Trò chuyện gửi nội dung hội thoại đến CLI hoặc API HTTPS đã chọn. Các công cụ này có thể kết nối dịch vụ của họ. Quyền đọc tệp, dùng web, sửa tệp và chạy lệnh của Claude Code mặc định tắt. Khi bật, nội dung tệp và từ khoá có thể được gửi ra ngoài. Thư mục làm việc không giới hạn quyền truy cập. Lệnh dùng quyền của bạn.
- MCP mặc định tắt. Khi chọn hồ sơ, Claude Code có thể kết nối các máy chủ HTTPS trong hồ sơ và gọi công cụ mà không hỏi lại. Tasba lưu tên, địa chỉ công khai, danh sách máy chủ và tên header trong chat-mcp.toml. Giá trị header nằm trong Windows Credential Manager và môi trường của tiến trình Claude. Không đặt khoá trong địa chỉ. Chỉ khi bạn yêu cầu nhập, Tasba mới đọc cấu hình MCP của Claude Code, Cursor và Command Code, không chỉnh sửa các tệp này.
- Plugin gửi trường cấu hình, khoá API và truy vấn đến dịch vụ tương ứng. Đăng nhập có thể kết nối nhà cung cấp OAuth như Google. Plugin đi kèm hỗ trợ Stripe, Polar, Lemon Squeezy, Gumroad, Paddle, Dodo Payments, Shopify, Linear, Vercel, Sentry, Supabase, Resend, Plausible, DataFast, Dub, Instagram, X, Google Analytics, Search Console, YouTube, npm, crates.io, PyPI/PyPI Stats, LeetCode, DeepSeek, OpenRouter, CoinGecko và Twelve Data. Thẻ trạng thái hỏi GitHub, Claude, OpenAI, Cloudflare, npm, Vercel và Supabase. Xem [cấu hình plugin](crates/platform/plugin) trước khi bật. Plugin tự thêm có thể chạy lệnh hoặc gọi máy chủ MCP.

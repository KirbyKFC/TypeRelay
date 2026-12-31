# TypeRelay

TypeRelay 是用 Rust 编写的 Windows 10/11 x64 键入助手。它可以通过键盘扫描码输入文本，向兼容 Base47 v1 的接收页发送压缩文本或文件，支持断点续传和分块补传。

## 使用

- 输入文本或打开文本文件后，点击“开始输入文本”。按 `Ctrl+Alt+V` 可直接读取剪贴板并开始倒计时。
- 压缩传输文本时，在接收端用新版 Edge 或 Chrome 打开发行包中的 `receivers/rx47.html`。在发送端点击“压缩发送文本”，确认后在倒计时内点击网页接收区。发送完成后点 `Verify` 校验并解压，点 `Copy all` 复制全文。长文本可以分页查看。
- 发送文件时，先在目标端打开兼容 Base47 v1 的接收页。点击“选择文件并发送”，核对文件名、大小和 SHA-256，在倒计时内点击接收区域。
- 中断后保留接收页数据。普通模式填写 `数量:末尾字符`，分块模式填写 Repair 码，文件传输时再选择同一文件。压缩文本请保持编辑框内容不变，点击“续传压缩文本”或“补传压缩文本”。
- 按 `Esc` 停止。传输完成后点击接收页的 Verify，确认 PASS 并核对文件名和 SHA-256。

压缩发送保留编辑框中的换行和 Tab，按 UTF-8 计算最多 16 MiB。确认窗口显示原始大小、gzip 大小和本次需键入的字符数。短文本直接键入通常更快。旧接收页仍可保存 `TypeRelay.txt.gz`，手动解压后按 UTF-8 打开。压缩不提供加密。

仅在已获授权的环境中使用。扫描码模式需使用美式英文键盘并关闭 Caps Lock。本机无法检测远程桌面内部的焦点变化，请确认输入位置。

## 构建

安装 Rust stable、Visual Studio C++ x64 构建工具和 Windows SDK。在开发者 PowerShell 中执行以下命令。

```powershell
cargo build --locked --release --bin TypeRelay
```

生成的程序位于 `target\release\TypeRelay.exe`。

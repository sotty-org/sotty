# Apple TLS 接口核对

2026-10-27。实现通过 Network.framework 的 NWConnection 建立 TLS 1.3/TCP。连接只有进入 ready 且 verify callback 完成后才发送 hello/token。

- [NWProtocolTLS.Options](https://developer.apple.com/documentation/network/nwprotocoltls/options)：提供 TLS 安全选项；使用固定服务名 `sotty.local` 与最低 TLS 1.3。
- [sec_protocol_options_set_verify_block](https://developer.apple.com/documentation/Security/sec_protocol_options_set_verify_block(_:_:_:))：握手期间的自定义信任检查。先比较外带配对中固定的 DER SHA256，再使用该叶证书作为唯一信任锚。
- [SecTrustSetAnchorCertificates](https://developer.apple.com/documentation/security/sectrustsetanchorcertificates(_:_:)) 与 [Configuring a Trust](https://developer.apple.com/documentation/security/configuring-a-trust)：配置指定锚证书，保持 SSL 服务名策略与系统信任评估；关闭网络取证，避免额外证书请求。
- [NWConnection.send](https://developer.apple.com/documentation/network/nwconnection/send(content:contentcontext:iscomplete:completion:))：contentProcessed 用于释放本地发送队列预算。它不代表远端程序执行，不使用 idempotent 模式重发终端输入。

本地发送队列限制 64 帧/1 MiB；正在发送帧计入预算。接收帧最大 4 MiB，网络到主线程的可靠事件最多 64 项，完整状态每个 view 只保留最新一份，最多 8 个 view。写入超时或队列溢出断开，不能无限缓存旧按键。

凭据保存为 Keychain generic-password 项，WhenUnlockedThisDeviceOnly，不用 UserDefaults。配对字段、终端输入和 TLS 错误不输出到日志。协议安全结论还需要结合宿主端实现审查与真机链路验证，不能仅由客户端 build 通过推出。

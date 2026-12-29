# 屏幕 UDP 加速 · Screen UDP

[English](#en) · [日本語](#ja)

中继默认只监听 TCP。普通聊天、文件、屏幕授权和首帧继续走 TCP。开启加速、观看者获得授权且两端都支持时，画面可以切到 WebRTC。已有控制权限的用户还可以通过 WebRTC 数据通道发送输入。UDP 断开时画面会尝试回到 TCP，控制可能暂停，需要重新点击控制。旧版查看器在控制期间可能保持 TCP，结束控制后再试。

## 新建

先确认 VPS 有能从两端直达的固定 IPv4。示例名称和地址只用于说明，请替换为自己的值。按[部署指南](setup.md)操作，在生成材料时使用下面的命令。不要在已有目录重新生成证书。

```sh
sh deploy/prepare.sh relay.example.org ./private-relay --screen-udp 192.0.2.10
```

生成的 UDP 名单只包含第一台主机。公网 HTTPS 继续使用原有域名或独立 IP，UDP 单独公布数值 IPv4。若只有 IPv6、代理不支持 UDP 或不希望公布 VPS 地址，请选 TCP。

## 已有自建中继

先复制配置、保留原证书，在独立测试端口用 `--check` 检查。已配置 `screenUdp` 的线路可沿用相同字段。如需手动添加，将下列对象合并到 VPS 的 `relay.json`，把占位符换成已登记主机的隧道证书 SHA-256 指纹。

```json
{
  "screenUdp": {
    "address": "192.0.2.10",
    "hosts": ["REPLACE_WITH_REGISTERED_FINGERPRINT"],
    "maxHostBitrateMbps": 10
  }
}
```

- `hosts` 可指定 1 至 32 台已登记的主机。**省略这个字段会让全部已登记主机都能申请加速**，包括以后新增的主机。空列表和未登记的指纹会报错。
- 每台主机的双向媒体载荷共用带宽额度，默认 10 Mbps，可设为 1 至 200。超过预算时丢弃相应数据包。此额度不限制 TCP。
- `tunnelHost` 必须为 IPv4 监听地址。授权后在云防火墙和 VPS 上放行与隧道相同端口号的 UDP，默认 7443。观看端和主机都需要到达此 UDP 端口。保留原 TCP 端口，无需开放额外媒体端口范围。
- systemd 使用原服务。Docker 需要额外的端口映射。请在所有 Compose 操作中使用同一组文件。若修改端口，内外 UDP 端口必须一致，并与主机连接的隧道端口相同。

```sh
docker compose -f compose.yaml -f compose.udp.yaml config
docker compose -f compose.yaml -f compose.udp.yaml pull
docker compose -f compose.yaml -f compose.udp.yaml up -d
```

## 验收与回退

1. 在 VPS 本机查看 `--status` 或回环健康接口。确认每台主机的 `connected` 和 `screenUdp.listening`。UDP 端口被占时后者为 false，TCP 仍可用。
2. 从外网打开获授权的屏幕，先确认 TCP 画面可用，再看客户端实际选中的 UDP 中继线路、画面变化和对应公网端口的 `bytesForwarded` 增量。仅探针成功不能证明视频正在中继。另看 `pairs` 和 `droppedPackets`。这些是进程内计数，重启后归零。
3. 在隔离环境仅中断 UDP，确认画面回到 TCP。检查其他主机仍可使用。未实测的网络、设备和路由应明确标记。
4. 可先在 TaroBird 关闭屏幕加速。若需完全移除，在维护窗口恢复原配置或删去整个 `screenUdp`，关掉额外的 UDP 防火墙规则，Compose 只使用基础文件重新部署。不要删除配对或重签证书。

## 多个 IPv4 和共用入口

一台 VPS 上有多个 IPv4 时，先从外网确认 UDP 回包的源地址和公布的地址一致。监听全部网卡时，系统可能从另一地址回包。原生部署可把 `tunnelHost` 设为对应的本机网卡 IPv4。它也会改变 TCP 隧道的监听范围，先在独立端口验证所有主机还能接入。若有地址转换或容器网络，请在宿主机核对端口映射和回程地址，容器内不要填写未分配给它的公网地址。仅看到 `listening` 不能证明外网能收到回包。

可选的 `screenUdp.maxRepliesPerSecond` 设置匿名探测和认证挑战的限速，两类应答各自默认每秒 2500 次，每类可调范围 200 到 5000。每类还有独立的来源限制。通过认证的过期凭据挑战按主机单独限速。调高限速会增加应答流量，日常部署建议保留默认值。回退到不识别 `maxRepliesPerSecond` 的版本时，请恢复原配置，或先从副本删除该字段并验证。

<a id="en"></a>
## Screen UDP setup

Screen video can use WebRTC over UDP after the first TCP frame. With permission, screen input can also use the encrypted data channel. Control may pause when the video returns to TCP. Older viewers may defer rejoining UDP while controlling. This is opt-in.

Use the full [setup guide](setup.en.md), substituting the first command above for credential preparation. Existing installations can retain their keys and merge the example object. Replace the example address with your reachable VPS IPv4 and the placeholder with a registered tunnel certificate fingerprint. Omitting the list permits **all** configured Hosts.

Keep the normal TCP ports and allow UDP on the same tunnel port for both peers. With Docker, include both Compose files. Check local status, moving video, the selected route, per-Host byte counters and TCP recovery. To roll back, disable acceleration in TaroBird, remove the object and UDP mapping, and close the UDP firewall rule during maintenance.

On a multi-address VPS, verify externally that UDP replies come from the advertised address. With a native service, bind `tunnelHost` to the matching local IPv4 if necessary. This changes the TCP tunnel binding too. For containers or NAT, verify both the port mapping and the return route. The optional `screenUdp.maxRepliesPerSecond` limits anonymous discovery and authentication challenges separately to 2500 replies per second each by default (200–5000). Authenticated stale nonce responses have a separate budget per Host. Restore the original configuration or remove `maxRepliesPerSecond` from a copy before rolling back to an older relay that rejects unknown fields.

<a id="ja"></a>
## 画面用 UDP の設定

通常は TCP だけで使えます。UDP は実験的なオプションです。最初の映像は TCP で届き、両端が対応していれば WebRTC に切り替わります。許可された操作には暗号化されたデータチャネルも使われます。UDP が途切れると映像は TCP への復帰を試みます。操作は一時停止する場合があります。

1. **新規構築**　[導入手順](setup.ja.md)の準備コマンドに `--screen-udp 192.0.2.10` を追加し、例のアドレスを VPS の到達可能な固定 IPv4 に置き換えます。既存の鍵や証明書は再生成せず、設定のコピーで試してください。
2. **対象のパソコン**　上の設定例の `hosts` に登録済みのトンネル証明書の SHA-256 フィンガープリントを指定します。省略すると今後追加するものを含む**すべての登録済みホスト**が対象になります。`maxHostBitrateMbps` はホストごとに既定で 10、範囲は 1～200 です。
3. **通信経路**　既存の TCP を維持し、トンネルと同じ番号の UDP ポートを両端から利用できるようにします。Docker では毎回 `docker compose -f compose.yaml -f compose.udp.yaml` を使います。複数の IP がある場合は返信元の IP も確認してください。`tunnelHost` は TCP の待ち受け先も変更します。
4. **確認と復旧**　外部回線で映像が動き、該当ホストの `bytesForwarded` が増えることを確認します。テスト環境で UDP だけを止めて TCP に戻ることも確認します。元に戻すにはアプリで加速を無効にし、保守時間帯に元の設定、ポート割り当て、ファイアウォール規則を復元します。

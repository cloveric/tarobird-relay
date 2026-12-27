# 运行与维护

## 一台 VPS 接多台主机

共用同一个 `serverName` 和隧道入口，每台主机有自己的公网端口、客户端证书、客户端私钥和业务 HTTPS 私钥。让每台电脑自行生成密钥和 CSR，只传递公用请求和证书。用受信任的隧道 CA 签发用途为 `clientAuth` 的新客户端证书。多 CA 时可在 `tls.ca` 里组合受信任的 CA 公共证书，仍要逐个登记叶证书指纹。新主机必须信任隧道服务器的 CA。不要把第一台主机的客户端私钥复制给其他人。

在持有客户端证书的电脑运行 `openssl x509 -in tunnel-client.pem -noout -fingerprint -sha256`，只取等号后的冒号分隔值，私下交给中继管理员。把下面的字段合入 `relay.json`，示例占位符需要替换。再开放对应 TCP 端口并更新 Compose 映射，主机的 origin 也要使用自己的端口。

```json
{
  "additionalHosts": [
    {"publicPort": 8444, "clientFingerprint256": "REPLACE_WITH_SECOND_HOST_SHA256"}
  ]
}
```

同一个端口不能被两个主机占用，相同证书指纹也不能重复登记。配置项 `publicHost` 和 `tunnelHost` 只接受监听 IP，默认均为 `0.0.0.0`。默认公网端口为 443，准备脚本选用 8443。`healthPort` 可选，随附部署方案需要它。`tls` 文件相对配置文件所在目录解析。

## 连接与资源

`maxConnections` 限制每台主机的公网连接，默认 256，示例 128。`maxTotalConnections` 限制整个进程的公网连接，默认 512。两者均可设为 1–4096。各主机有独立的等待队列和连接池，但共享进程总量、CPU 和带宽。需要更强隔离时可分开运行。不要在小 VPS 上未测就调大上限。

- 公网和隧道握手有独立限额与超时。慢握手最多占每个入口一半的名额（至少 1），额外一个快速握手机会最多 500 毫秒，仍受总量限制。
- v4 预热池根据容量自动配置，单主机最多四条，约 270 秒后主动回收。等待新连接和等待主机首个响应分别限时 10 秒。接入失败不重放业务数据。
- 旧控制连接有回应时拒绝重复接管。连续 45 秒未收到心跳应答，清理该控制连接。控制中断清理对应等待项和预热池。已经配对的流可以继续传输，服务进程重启或数据网络中断仍会断开。双向均空闲 10 分钟后释放，单向正常结束后给另一方向 10 秒可随传输进度延长的收尾时间。
- 进程 RSS 不包含全部内核网络缓冲，也不代表整台 VPS 的内存。长期观察系统可用内存、交换空间、文件描述符、实际下载延迟和健康接口响应。机器过载、端口开放或防火墙丢包不能仅靠更换编程语言解决。

## 排查顺序

| 看到的结果 | 下一步 |
|---|---|
| `--check` 失败 | 检查 TLS 文件路径、读权限、密钥配对、端口和指纹重复、未支持配置。不要跳过认证。 |
| `--health` 失败 | 检查本地健康端口、运行配置和进程日志。新配置尚未生效时，CLI 的端口检查也可能失败。 |
| `--health` 成功、`--status` 失败 | 找出 `hosts` 中离线的公网端口，核对该电脑是否休眠、隧道可达、证书指纹、CA 和有效期。不要仅因主机离线重启整个中继。 |
| 在线但 `pending` 持续增多 | 查主机回连能力、资源占用和隧道端口。`standby` 是待用连接，`active` 是已配对的数据流。 |
| 外网 HTTPS 失败 | 检查公网入口对应关系、DNS、证书 SAN、主机本地 HTTPS 监听和防火墙。健康 JSON 不等于端到端通过。 |

## 证书维护

`deploy/renew.sh` 在 VPS 使用可信 Certbot、flock、OpenSSL 3 和已经配置好的 webroot。在剩余有效期不到总有效期的三分之一或不足三天时重新申请，以较早者为准。需要 GNU date。成功验证后在同一文件系统替换。使用短期 IP 证书时请密切监控续期。以下为可选的 root 定时任务示例，需先完成手动签发、核实 Certbot 路径、替换域名或 IP，并安排失败告警：

```text
PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
17 */6 * * * /usr/local/sbin/tarobird-renew relay.example.com /var/lib/tarobird-chain /var/lib/tarobird-acme
```

电脑端须定期经已核验 SSH 获取新的公用证书链，按[安装第 4 步](setup.md)运行 `accept-chain.sh`。该脚本验证信任、域名或 IP、有效期、密钥匹配和过期时间是否后移，保留上一版 `fullchain.previous.pem`。相同证书会直接返回。脚本不接收业务私钥文件，也不会重启主机。根据自己主机的部署方式，在空闲时加载新链并从外网核验。无人值守场景需单独配置电脑端的取回和加载任务。此流程不轮换隧道证书。

## 隧道证书轮换和新增主机

准备脚本生成的隧道证书有效期为一年。检查两端证书有效期并预留维护窗口。在保存签发材料的电脑上，进入私有工作目录，运行以下命令检查初始证书。后续以两端实际运行的证书为准。

```sh
openssl x509 -in vps/tunnel-server.pem -noout -dates
openssl x509 -in host/tunnel-client.pem -noout -dates
openssl x509 -in host/tunnel-ca.pem -noout -dates
```

1. 在需换证的一端用新目录生成密钥和请求。新增主机也按此操作。密钥留在该端，只把请求交给离线签发者。

```sh
umask 077
mkdir next && cd next || exit 1
openssl req -new -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes \
  -subj /CN=relay-peer -keyout peer.key -out peer.csr
```

2. 签发者核实请求的所有者、角色及文件来源，在离线签发目录中将请求保存为 `peer.csr`。以下默认签客户端证书。只有管理员为中继服务器换证时才选 `server`。服务端名称与准备脚本一致。

```sh
set -eu
umask 077
role=client
case "$role" in
  client) purpose=sslclient; printf '%s\n' 'extendedKeyUsage=clientAuth' >peer.ext ;;
  server) purpose=sslserver; printf '%s\n' 'extendedKeyUsage=serverAuth' 'subjectAltName=DNS:tarobot-tunnel.internal' >peer.ext ;;
  *) exit 1 ;;
esac
printf '%s\n' 'basicConstraints=critical,CA:FALSE' 'keyUsage=critical,digitalSignature' >>peer.ext
openssl req -in peer.csr -verify -noout
openssl x509 -req -in peer.csr -CA host/tunnel-ca.pem -CAkey issuer/tunnel-ca.key \
  -set_serial "0x$(openssl rand -hex 16)" -days 365 -extfile peer.ext -out peer.pem
openssl verify -purpose "$purpose" -CAfile host/tunnel-ca.pem peer.pem
openssl x509 -in peer.pem -noout -fingerprint -sha256
```

3. 签发者只返回 `peer.pem` 和公开的 CA 证书。接收方通过可信渠道核对 CA 和证书指纹。客户端换证要同时更新中继里对应主机的指纹。服务端换证无需改客户端指纹。新增主机还需按本页开头的说明分配独立公网端口。
4. 先用副本和独立端口验证新凭据，再在约定窗口加载。保留旧证书、旧密钥与旧配置用来回退。若涉及密钥泄露，撤销受影响的信任，禁止回退到泄露的密钥。CA 即将到期时需另行安排全体主机更换信任链。

## 更新和回退

1. 记录当前版本、配置、证书文件权限、服务名和健康状态，保留原二进制或镜像。新旧版本使用独立的测试端口。不要把正在用的同一台主机强行接入两个争用同一身份的控制连接。
2. 先对配置副本执行 `--check`，用独立测试主机跑一次真实 HTTPS、附件和重连。仅通过 TCP 端口检查不够。
3. 配置和证书在启动时读取，切换会中断此进程的所有主机。约定空闲窗口后替换二进制并重启对应服务，或重新构建和创建 Compose 容器。切换后重新验证 `--health`、`--status` 和主机身份。
4. 失败时只停止新实例，恢复原文件与原服务。保留配对、主机公钥和业务密钥。旧版专为 Node 服务设计的升级脚本或守护程序不负责这个独立服务。

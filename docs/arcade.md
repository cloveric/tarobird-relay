# 街机联机中转

给 [TaroBird Arcade](https://github.com/cloveric/tarobird-arcade) 的玩家用短房号联机。朋友输入 `K7M-9P2` 就能加入，不需要证书、域名或配置文件。

它和 TaroBird 的主机隧道是同一个程序的两种用法，各自一个进程、一个端口，互不影响。不玩街机就不用管它。

> 需要支持房号的 TaroBird Arcade 版本。v0.23.0 及更早版本不能使用。

## 开始

在 VPS 上放行 **TCP 7450**，云厂商控制台和系统防火墙都要放行。然后任选一种方式。

**直接运行**

```sh
cargo build --locked --release
target/release/tarobird-relay arcade --address play.example.com
```

把打印出来的 `tarobird-relay://…` 那一行粘贴到游戏的联机设置里。没有域名就填 VPS 的公网 IP。只有开房的人要粘贴，朋友粘贴邀请就行。

**Docker Compose（Linux）**

```sh
docker compose -f compose.arcade.yaml up -d --build
```

使用主机网络，这样每位玩家的限额才能按各自的地址计算。这个示例只有开放模式，私有模式请用另外两种方式。

**systemd**（251 或更高版本）

```sh
sudo install -m 0755 target/release/tarobird-relay /usr/local/bin/tarobird-relay-arcade
sudo install -m 0644 deploy/tarobird-relay-arcade.service /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl enable --now tarobird-relay-arcade
```

程序单独存成一个文件，升级街机中转不会动到正在运行的主机隧道。

## 只给自己人开房

默认谁知道地址都能开房，靠限额防止滥用。加上 `--private` 后，只有拿到那一行的人能开房，其他人仍然可以凭房号加入。

首次启动会生成钥匙文件，以后一直沿用。钥匙不会写进日志，用 `--link` 查看要粘贴的那一行：

```sh
# 直接运行
target/release/tarobird-relay arcade --private --address play.example.com --link

# systemd：先在 /etc/default/tarobird-relay-arcade 写入
#   ARCADE_ARGS=--private --key-file /var/lib/tarobird-relay-arcade/open.key
# 重启服务，然后
sudo tarobird-relay-arcade arcade --private \
  --key-file /var/lib/tarobird-relay-arcade/open.key --address play.example.com --link
```

要让旧的那一行失效，删掉钥匙文件并重启。

## 查看和调整

```sh
target/release/tarobird-relay arcade --status   # 房间数、对战数、流量
target/release/tarobird-relay arcade --help     # 所有选项
```

| 选项 | 默认 | 什么时候改 |
|---|---|---|
| `--max-rooms` | 64 | 玩的人多 |
| `--bulk-mbps` | 20 | 小带宽 VPS 调低。只限制加入时的存档传输，不影响对局手感 |
| `--listen` | `[::]:7450` | 换端口。换了以后 `--link` 也要带同样的 `--listen` |
| `--health-port` | 7451 | 只在本机监听，端口冲突时更换，0 为关闭 |

一局对战每个方向大约占用 100 kbit/s，这是按 v0.23.0 的报文长度估算的，实际以新版游戏为准。重启中转会断开所有房间，玩家需要重新开房。

## 隐私

见 [SECURITY.md](../SECURITY.md#街机房间)。协议细节见 [arcade-protocol.md](arcade-protocol.md)。

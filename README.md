# ringring

用浏览器收发私聊和群聊消息。服务使用 Axum、Tokio 和 MySQL。新消息通过服务器发送事件（SSE）通知浏览器，短暂断线期间使用轮询，重连后从数据库补齐消息。

## 聊天界面

- 「会话」将私聊和群聊分区显示，各区按最近消息排序。公共聊天室在「全部」顶部。每个会话都有最近消息、时间和未读数，看到最新消息时会同步已读位置。
- 「通讯录」查看好友和好友申请。「搜索」按昵称、用户名、群名查找，或用 `#ID` 精确定位。
- 在群聊右上角打开「群成员」，可以从成员名单进入私聊。群主可邀请或移出成员、修改群名和转让群主。成员可自行退群，群主需要先转让身份。
- 手机可通过「返回列表」切换会话。草稿按账号和会话保存在当前浏览器，刷新页面后可继续编辑。
- 点消息旁的「回复」可引用原文。点聊天右上角的「搜消息」可在当前会话中按关键词查找，点结果可跳转到对应位置。
- 在自己发出的消息旁点「撤回」，会话中的人会看到「消息已撤回」。原文会从聊天历史、搜索结果和引用预览中移除。
- 消息会显示发送状态。遇到网络中断时，点「重试」会沿用同一个发送编号，服务器只存储一条。未确认的消息会保留在当前标签页，刷新后仍可处理。

## 本机试用

安装带 Compose 的 Docker，在包含 `compose.yaml` 的目录中复制配置模板。在 `.env.compose` 中为 `MYSQL_ROOT_PASSWORD` 和 `MYSQL_PASSWORD` 填入两个不同的随机十六进制密码。

```sh
cp .env.compose.example .env.compose
docker compose --env-file .env.compose up -d --build
docker compose --env-file .env.compose ps
```

PowerShell 中用 `Copy-Item .env.compose.example .env.compose` 复制模板。应用和数据库都变为 `healthy` 后，打开 [本机聊天页](http://127.0.0.1:3000/chat)。通过 `APP_PORT` 可以修改本机端口。

注册并登录后，可从左侧的搜索列表、好友或最近私聊打开会话。群主进入自己的群后，可以在搜索结果中点击「邀请入群」。输入 `#123` 可精确查 ID，群聊搜索显示已加入的群。

## 让其他人访问

登录后点右上角的「分享」，填写朋友能访问的聊天域名，再复制邀请链接。朋友可以直接打开链接，或在登录页展开「通过域名连接」，输入同一个域名后注册、登录。两个人连接同一台服务器，就可以在公共聊天室发消息，也可以通过搜索找到对方发私聊。域名默认使用 HTTPS。局域网试用可填写完整的 HTTP 地址，例如 `http://192.168.1.20:3000`。

如果应用运行在家里的电脑上，可以用已配置的公网隧道将域名转发到 `http://127.0.0.1:3000`。网页中的域名输入用于连接或分享已有的服务器地址。测试公网访问时，可以用手机关闭 Wi‑Fi 后打开邀请链接。

在一台能公网访问且安装了 Docker Compose 的服务器上解压项目，让聊天域名的 DNS 指向服务器，并开放 TCP 80 和 443。按本机试用的方式填写数据库密码，再在 `.env.compose` 中设置 `CHAT_DOMAIN=chat.example.com`，把示例域名换成你的域名。Caddy 会申请并续签 HTTPS 证书。 [Caddy 自动 HTTPS](https://caddyserver.com/docs/automatic-https)

```sh
docker compose --env-file .env.compose -f compose.yaml -f compose.public.yaml up -d --build
docker compose --env-file .env.compose -f compose.yaml -f compose.public.yaml ps
curl --fail https://chat.example.com/health
```

健康检查返回 `{"status":"ok"}` 后，把 `https://chat.example.com/chat` 发给其他人。他们用浏览器注册后即可聊天。MySQL 通过容器网络供应用访问，应用的 HTTP 端口绑定本机回环地址。公网请求由 Caddy 转发，注册和登录按客户端 IP 限流。

域名应直接指向此服务器。如果部署机已有同网段的容器网络，可设置 `CHAT_PROXY_SUBNET`、`CHAT_PROXY_IP` 和 `CHAT_APP_PROXY_IP`，让代理和应用各占新网段中的一个地址。

## 登录和数据隐私

网页使用 HttpOnly 会话 Cookie，公网登录使用 HTTPS。更新到这一版后，使用旧网页登录方式的用户需要重新登录。浏览器的同一站点会共用登录状态，用两个浏览器配置或普通窗口和无痕窗口可以分别测试两个账号。程序调用可继续使用原有 Bearer API。

私聊由服务端限制为会话双方可读，群聊由当前成员访问。加入群聊后可查看群聊历史。公共聊天室对所有注册用户可见，当前允许公开注册。聊天数据库和备份含有可读的消息，服务没有端到端加密。草稿和待重试消息会按账号保存在本机浏览器。

## 数据和升级

MySQL 数据保存在 `mysql-data` 命名卷中，Caddy 证书保存在 `caddy-data` 卷中。执行 `docker compose down` 时沿用启动命令中的 `--env-file` 和 `-f` 参数，卷会保留。

升级前用下面的命令把 MySQL 导出到部署机上的 `ringring.sql`，然后用新版的相同 Compose 命令重建应用。启动时 SQLx 会自动应用迁移。沿用已有部署的 Compose 项目名和数据库配置，即可继续使用原有数据卷。如果改了部署目录名，启动时用 `-p` 指定原项目名。

```sh
docker compose --env-file .env.compose exec -T db sh -c \
  'MYSQL_PWD="$MYSQL_ROOT_PASSWORD" mysqldump -uroot --single-transaction --no-tablespaces "$MYSQL_DATABASE"' > ringring.sql
```

公网配置下执行备份时，把 `-f compose.yaml -f compose.public.yaml` 放在 `exec` 前。MySQL 容器只在初始化数据卷时读取初始密码。轮换密码时，需要同时更新 MySQL 账号和 `.env.compose`。

## Rust 开发

本机需要 Rust 1.94 或更高版本，以及启用了 TLS 的 MySQL 8。Compose 中的应用会要求使用 MySQL TLS。新建数据库时，由 MySQL 管理员执行以下 SQL，并换成自己的开发密码。

```sql
CREATE DATABASE rust_web CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci;
CREATE USER 'rust_web'@'127.0.0.1' IDENTIFIED BY 'replace_me';
GRANT SELECT, INSERT, UPDATE, DELETE, CREATE, ALTER, INDEX, REFERENCES
ON rust_web.* TO 'rust_web'@'127.0.0.1';
```

复制 `.env.example` 为 `.env`，填写 `DATABASE_URL`，在项目目录执行 `cargo run --locked`。终端启动成功后会打开聊天页。连接地址中的保留字符需要百分号编码。

| 环境变量 | 用途 |
| --- | --- |
| `DATABASE_URL` | 必填，MySQL 连接地址 |
| `APP_ADDR` | 默认 `127.0.0.1:3000` |
| `APP_OPEN_BROWSER` | `auto` 在交互式终端中打开浏览器，`true` 强制打开，`false` 关闭 |
| `SESSION_TTL_HOURS` | 会话有效期，默认 24 小时，可设为 1–720 |
| `APP_TRUSTED_PROXY_IP` | 可选，只从这个直接连接的代理读取 `X-Rust-Chat-Client-IP`。公网 Compose 自动配置 |
| `RUST_LOG` | Rust 日志级别过滤器。改名前的 `rust_web=info` 可更新为 `ringring=info` |

`/live` 用于检查进程是否存活，`/health` 检查 MySQL 是否就绪。接口定义可从服务的 `/openapi.yaml` 下载，也可在仓库中阅读。 [OpenAPI 定义](openapi.yaml)

## 验证

```sh
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
```

完整集成测试使用两个专用 MySQL 库，库名均须以 `_test` 结尾。用上面的建库方式创建两个库，分别设置 `TEST_DATABASE_URL` 和 `TEST_LEGACY_DATABASE_URL`，然后执行 `cargo test --locked -- --include-ignored`。

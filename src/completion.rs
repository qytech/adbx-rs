use crate::adb;
use crate::cache;
use crate::session;
use crate::store::Store;
use clap::{Arg, ArgAction, Command, ValueHint};
use clap_complete::engine::{ArgValueCompleter, CompletionCandidate};
use clap_complete::env::{Bash, Elvish, EnvCompleter, Fish, Powershell, Shells, Zsh};
use std::cell::RefCell;
use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::io::Write;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
struct CompletionContext {
    original_args: Vec<String>,
    norm_args: Vec<String>,
    norm_index: usize,
    current_dir: Option<PathBuf>,
    zsh_native_files: bool,
}

thread_local! {
    static COMPLETION_CTX: RefCell<Option<CompletionContext>> = const { RefCell::new(None) };
}

struct ContextGuard(Option<CompletionContext>);

impl ContextGuard {
    fn push(ctx: CompletionContext) -> Self {
        let prev = COMPLETION_CTX.with(|slot| slot.borrow_mut().replace(ctx));
        Self(prev)
    }
}

impl Drop for ContextGuard {
    fn drop(&mut self) {
        let prev = self.0.take();
        COMPLETION_CTX.with(|slot| *slot.borrow_mut() = prev);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CompletionMode {
    Normal,
    AfterLeadingTarget,
    NativeOnly,
}

#[derive(Debug)]
struct NormalizedInput {
    args: Vec<OsString>,
    index: usize,
    mode: CompletionMode,
    direct_candidates: Option<Vec<CompletionCandidate>>,
}

struct AdbxEnvCompleter<S>(S);

pub const fn adbx_shells() -> Shells<'static> {
    Shells(&[
        &AdbxEnvCompleter(Bash),
        &AdbxEnvCompleter(Elvish),
        &AdbxEnvCompleter(Fish),
        &AdbxEnvCompleter(Powershell),
        &AdbxEnvCompleter(Zsh),
    ])
}

impl<S: EnvCompleter> EnvCompleter for AdbxEnvCompleter<S> {
    fn name(&self) -> &'static str {
        self.0.name()
    }

    fn is(&self, name: &str) -> bool {
        self.0.is(name)
    }

    fn write_registration(
        &self,
        var: &str,
        name: &str,
        bin: &str,
        completer: &str,
        buf: &mut dyn Write,
    ) -> std::io::Result<()> {
        if self.0.name() == "zsh" {
            return write_zsh_registration(var, name, bin, completer, buf);
        }
        self.0.write_registration(var, name, bin, completer, buf)
    }

    fn write_complete(
        &self,
        cmd: &mut Command,
        mut args: Vec<OsString>,
        current_dir: Option<&Path>,
        buf: &mut dyn Write,
    ) -> std::io::Result<()> {
        if args.is_empty() {
            return Ok(());
        }
        let index = match self.0.name() {
            "fish" | "powershell" => args.len().saturating_sub(1),
            _ => {
                let idx: usize = std::env::var("_CLAP_COMPLETE_INDEX")
                    .ok()
                    .and_then(|i| i.parse().ok())
                    .unwrap_or_default();
                if args.len() == idx {
                    args.push(OsString::new());
                }
                idx
            }
        };
        if index >= args.len() {
            return Ok(());
        }

        let zsh_native_files = self.0.name() == "zsh"
            && std::env::var_os("_ADBX_ZSH_NATIVE_FILES")
                .is_some_and(|v| !v.is_empty() && v != "0");
        let candidates =
            complete_with_context(cmd.clone(), &args, index, current_dir, zsh_native_files)?;
        write_shell_candidates(self.0.name(), &candidates, buf)
    }
}

const ZSH_NATIVE_FILES_PREFIX: &str = "__ADBX_ZFILES__:";

fn sh_quote_token(s: &str) -> String {
    if !s.is_empty()
        && s.chars().all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, '/' | '_' | '-' | '.' | '@' | '+' | '=')
        })
    {
        return s.to_string();
    }
    format!("'{}'", s.replace('\'', "'\\''"))
}

fn write_zsh_registration(
    var: &str,
    name: &str,
    bin: &str,
    completer: &str,
    buf: &mut dyn Write,
) -> std::io::Result<()> {
    let escaped_name = name.replace('-', "_");
    let bin = sh_quote_token(bin);
    let completer = sh_quote_token(completer);

    let script = r#"#compdef BIN
function _clap_dynamic_completer_NAME() {
    local _CLAP_COMPLETE_INDEX=$(expr $CURRENT - 1)
    local _CLAP_IFS=$'\n'

    local completions=("${(@f)$( \
        _CLAP_IFS="$_CLAP_IFS" \
        _CLAP_COMPLETE_INDEX="$_CLAP_COMPLETE_INDEX" \
        _ADBX_ZSH_NATIVE_FILES="1" \
        VAR="zsh" \
        COMPLETER -- "${words[@]}" 2>/dev/null \
    )}")

    if [[ -n $completions ]]; then
        local -a dirs=()
        local -a other=()
        local zfiles_kind=""
        local zfiles_glob=""
        local completion
        for completion in $completions; do
            if [[ "$completion" == __ADBX_ZFILES__:* ]]; then
                local spec="${completion#__ADBX_ZFILES__:}"
                zfiles_kind="${spec%%:*}"
                zfiles_glob="${spec#*:}"
                continue
            fi
            local value="${completion%%:*}"
            if [[ "$value" == */ ]]; then
                local dir_no_slash="${value%/}"
                if [[ "$completion" == *:* ]]; then
                    local desc="${completion#*:}"
                    dirs+=("$dir_no_slash:$desc")
                else
                    dirs+=("$dir_no_slash")
                fi
            else
                other+=("$completion")
            fi
        done
        [[ -n $dirs ]] && _describe -V 'values' dirs -S '/' -r '/'
        [[ -n $other ]] && _describe -V 'values' other
        if [[ "$zfiles_kind" == "dirs" ]]; then
            _files -/
        elif [[ "$zfiles_kind" == "files" ]]; then
            if [[ -n "$zfiles_glob" ]]; then
                _files -g "$zfiles_glob"
            else
                _files
            fi
        fi
    fi
}

compdef _clap_dynamic_completer_NAME BIN"#
        .replace("NAME", &escaped_name)
        .replace("COMPLETER", &completer)
        .replace("BIN", &bin)
        .replace("VAR", var);

    writeln!(buf, "{script}")
}

fn write_shell_candidates(
    shell_name: &str,
    candidates: &[CompletionCandidate],
    buf: &mut dyn Write,
) -> std::io::Result<()> {
    match shell_name {
        "fish" | "powershell" => {
            for candidate in candidates {
                write!(buf, "{}", candidate.get_value().to_string_lossy())?;
                if let Some(help) = candidate.get_help() {
                    write!(
                        buf,
                        "\t{}",
                        help.to_string().lines().next().unwrap_or_default()
                    )?;
                }
                writeln!(buf)?;
            }
        }
        "zsh" => {
            let ifs = std::env::var("_CLAP_IFS").ok();
            let sep = ifs.as_deref().unwrap_or("\n");
            for (i, candidate) in candidates.iter().enumerate() {
                if i != 0 {
                    write!(buf, "{sep}")?;
                }
                let raw_val = candidate.get_value().to_string_lossy();
                if raw_val.starts_with(ZSH_NATIVE_FILES_PREFIX) {
                    write!(buf, "{raw_val}")?;
                    continue;
                }
                write!(buf, "{}", escape_zsh_value(&raw_val))?;
                if let Some(help) = candidate.get_help() {
                    write!(
                        buf,
                        ":{}",
                        escape_zsh_help(help.to_string().lines().next().unwrap_or_default())
                    )?;
                }
            }
        }
        _ => {
            let ifs = std::env::var("_CLAP_IFS").ok();
            let sep = ifs.as_deref().unwrap_or("\n");
            for (i, candidate) in candidates.iter().enumerate() {
                if i != 0 {
                    write!(buf, "{sep}")?;
                }
                write!(buf, "{}", candidate.get_value().to_string_lossy())?;
            }
        }
    }
    Ok(())
}

fn escape_zsh_value(s: &str) -> String {
    s.replace('\\', "\\\\").replace(':', "\\:")
}

fn escape_zsh_help(s: &str) -> String {
    s.replace('\\', "\\\\")
}

/// 在保留原始 `Cli` 解析和 `--help` 行为的前提下，构建用于动态与静态 Shell 补全的命令树。
pub fn completion_command(mut cmd: Command) -> Command {
    cmd = cmd.mut_subcommand("uninstall", |sub| {
        sub.arg(
            Arg::new("keep_data")
                .short('k')
                .action(ArgAction::SetTrue)
                .help("卸载应用但保留数据与缓存目录"),
        )
        .arg(
            Arg::new("user")
                .long("user")
                .value_name("USER_ID")
                .help("指定 Android 用户 ID"),
        )
        .arg(
            Arg::new("package")
                .value_name("PACKAGE")
                .num_args(0..=1)
                .add(ArgValueCompleter::new(complete_packages))
                .help("要卸载的手机应用包名"),
        )
    });

    cmd = cmd
        .subcommand(build_install_command(
            "install",
            "安装单个 APK/APEX 包到设备",
            false,
            APK_EXTS,
        ))
        .subcommand(build_install_command(
            "install-multiple",
            "安装分包 APK 到设备",
            true,
            MULTI_APK_EXTS,
        ))
        .subcommand(build_install_command(
            "install-multi-package",
            "原子安装多个应用包到设备",
            true,
            MULTI_APK_EXTS,
        ))
        .subcommand(build_transfer_command(
            "push",
            "推送本地文件或目录到设备",
            "paths",
            &[
                ("sync", None, "仅推送修改时间有变化的本地文件"),
                ("n", Some('n'), "演练模式，不实际写入设备"),
                ("q", Some('q'), "静默模式，隐藏进度输出"),
                ("Z", Some('Z'), "禁用压缩传输"),
            ],
            ArgValueCompleter::new(complete_push_args),
        ))
        .subcommand(build_transfer_command(
            "pull",
            "从设备拉取文件或目录到本机",
            "paths",
            &[
                ("a", Some('a'), "保留文件时间戳与权限模式"),
                ("q", Some('q'), "静默模式，隐藏进度输出"),
                ("Z", Some('Z'), "禁用压缩传输"),
            ],
            ArgValueCompleter::new(complete_pull_args),
        ))
        .subcommand(build_backup_command())
        .subcommand(build_local_file_command(
            "restore",
            "从本地备份文件恢复设备数据",
            "file",
            ValueHint::FilePath,
            1..=1,
            file_completer(BACKUP_EXTS),
        ))
        .subcommand(build_local_file_command(
            "sideload",
            "通过 Recovery Sideload 刷入本地 OTA 更新包",
            "ota_package",
            ValueHint::FilePath,
            1..=1,
            file_completer(ZIP_EXTS),
        ))
        .subcommand(build_local_file_command(
            "bugreport",
            "采集设备 Bugreport 并保存到本地路径",
            "path",
            ValueHint::AnyPath,
            0..=1,
            file_completer(ZIP_EXTS),
        ))
        .subcommand(build_local_file_command(
            "keygen",
            "生成 ADB 公私钥文件",
            "file",
            ValueHint::FilePath,
            1..=1,
            file_completer(&[]),
        ))
        .subcommand(build_local_file_command(
            "pubkey",
            "导出 ADB 公钥文件",
            "file",
            ValueHint::FilePath,
            1..=1,
            file_completer(&[]),
        ))
        .subcommand(build_sync_command())
        .subcommand(build_logcat_command())
        .subcommand(build_port_forward_command("forward", "管理宿主机到设备的端口转发"))
        .subcommand(build_port_forward_command("reverse", "管理设备到宿主机的反向端口转发"))
        .subcommand(
            Command::new("remount")
                .about("重新挂载系统分区为可写")
                .arg(
                    Arg::new("reboot")
                        .short('R')
                        .action(ArgAction::SetTrue)
                        .help("需要时自动重启设备"),
                ),
        )
        .subcommand(
            Command::new("reconnect")
                .about("重置 ADB 连接")
                .arg(
                    Arg::new("target")
                        .value_name("TARGET")
                        .num_args(0..=1)
                        .add(static_completer(&[
                            ("device", "从设备侧重连"),
                            ("offline", "重置 offline/unauthorized 设备"),
                        ])),
                ),
        )
        .subcommand(
            Command::new("mdns")
                .about("mDNS 无线调试服务发现")
                .arg(
                    Arg::new("action")
                        .value_name("ACTION")
                        .num_args(0..=1)
                        .add(static_completer(&[
                            ("check", "检查 mDNS 是否可用"),
                            ("services", "列出局域网已发现的 ADB 服务"),
                        ])),
                ),
        );

    const VISIBLE_NATIVE_SIMPLE: &[(&str, &str)] = &[
        ("connect", "通过 TCP/IP 连接无线调试设备"),
        ("disconnect", "断开 TCP/IP 设备连接"),
        ("pair", "使用配对码与 Android 11+ 设备配对"),
        ("tcpip", "将设备 ADB 切换到指定 TCP 端口"),
        ("usb", "将设备切回 USB 调试模式"),
        ("root", "以 root 权限重启 adbd"),
        ("unroot", "以非 root 权限重启 adbd"),
        ("start-server", "确保本地 adb server 正在运行"),
        ("kill-server", "停止本地 adb server"),
        ("version", "显示原生 adb 版本"),
        ("get-state", "输出设备当前状态"),
        ("get-serialno", "输出设备序列号"),
        ("get-devpath", "输出设备路径"),
        ("disable-verity", "关闭 userdebug 设备的 dm-verity 校验"),
        ("enable-verity", "重新开启 dm-verity 校验"),
        ("exec-in", "执行原生 adb exec-in"),
        ("exec-out", "执行原生 adb exec-out"),
        ("emu", "向模拟器控制台发送命令"),
        ("ls", "列出远端目录内容"),
        ("jdwp", "列出设备上的 JDWP 进程 PID"),
        ("attach", "重新挂载已分离的 USB 设备"),
        ("detach", "分离 USB 设备供其他进程使用"),
    ];
    for (name, about) in VISIBLE_NATIVE_SIMPLE {
        if cmd.find_subcommand(name).is_none() {
            cmd = cmd.subcommand(Command::new(*name).about(*about));
        }
    }

    const HIDDEN_NATIVE_SIMPLE: &[&str] = &[
        "abb",
        "features",
        "fork-server",
        "host-features",
        "inc-server",
        "lolcat",
        "longcat",
        "nodaemon",
        "raw",
        "reboot-bootloader",
        "reboot-fastboot",
        "rescue",
        "server",
        "server-status",
        "track-app",
        "track-devices",
        "track-jdwp",
        "transport-id",
    ];
    for name in HIDDEN_NATIVE_SIMPLE {
        if cmd.find_subcommand(name).is_none() {
            cmd = cmd.subcommand(Command::new(*name).hide(true));
        }
    }

    cmd
}

const APK_EXTS: &[&str] = &["apk", "apex", "apks"];
const MULTI_APK_EXTS: &[&str] = &["apk", "apks", "apex", "dm", "fsv_sig", "idsig"];
const TOML_EXTS: &[&str] = &["toml"];
const HISTORY_EXPORT_EXTS: &[&str] = &["jsonl", "json", "sh"];
const BACKUP_EXTS: &[&str] = &["ab"];
const ZIP_EXTS: &[&str] = &["zip"];

const COMPRESSION_ALGOS: &[(&str, &str)] = &[
    ("any", "自动选择压缩算法"),
    ("none", "不压缩"),
    ("brotli", "Brotli 压缩"),
    ("lz4", "LZ4 压缩"),
    ("zstd", "Zstd 压缩"),
];

const LOGCAT_FORMATS: &[(&str, &str)] = &[
    ("threadtime", "日期时间 PID TID 等级 Tag 消息"),
    ("brief", "等级/Tag(PID): 消息"),
    ("time", "时间 等级/Tag(PID): 消息"),
    ("long", "完整元数据与空行分隔"),
    ("process", "仅等级(PID) 与消息"),
    ("tag", "仅等级/Tag 与消息"),
    ("raw", "仅原始消息文本"),
    ("color", "按日志等级 ANSI 着色"),
    ("epoch", "Unix 时间戳格式"),
    ("monotonic", "开机单调秒数格式"),
    ("uid", "附带 UID 信息"),
    ("usec", "微秒精度时间戳"),
    ("UTC", "UTC 时区时间"),
];

const LOGCAT_BUFFERS: &[(&str, &str)] = &[
    ("main", "主应用日志缓冲区"),
    ("system", "系统组件日志缓冲区"),
    ("radio", "基带与通信日志缓冲区"),
    ("events", "二进制事件日志缓冲区"),
    ("crash", "应用与系统崩溃缓冲区"),
    ("default", "默认缓冲区集合"),
    ("all", "全部可用缓冲区"),
];

const SYNC_PARTITIONS: &[(&str, &str)] = &[
    ("all", "同步所有分区"),
    ("data", "同步 /data 分区"),
    ("odm", "同步 /odm 分区"),
    ("odm_dlkm", "同步 /odm_dlkm 分区"),
    ("oem", "同步 /oem 分区"),
    ("product", "同步 /product 分区"),
    ("system", "同步 /system 分区"),
    ("system_dlkm", "同步 /system_dlkm 分区"),
    ("system_ext", "同步 /system_ext 分区"),
    ("vendor", "同步 /vendor 分区"),
    ("vendor_dlkm", "同步 /vendor_dlkm 分区"),
];

fn build_install_command(
    name: &'static str,
    about: &'static str,
    allow_partial: bool,
    preferred_exts: &'static [&'static str],
) -> Command {
    let mut cmd = Command::new(name)
        .about(about)
        .arg(Arg::new("forward_lock").short('l').action(ArgAction::SetTrue).help("锁定转发安装"))
        .arg(Arg::new("replace").short('r').action(ArgAction::SetTrue).help("覆盖替换已安装应用"))
        .arg(Arg::new("test").short('t').action(ArgAction::SetTrue).help("允许安装测试包 (testOnly)"))
        .arg(Arg::new("sdcard").short('s').action(ArgAction::SetTrue).help("安装到 SD 卡"))
        .arg(Arg::new("downgrade").short('d').action(ArgAction::SetTrue).help("允许版本号降级安装"))
        .arg(Arg::new("grant").short('g').action(ArgAction::SetTrue).help("自动授予所有运行时权限"))
        .arg(Arg::new("abi").long("abi").value_name("ABI").help("覆盖平台默认 ABI"))
        .arg(Arg::new("user").long("user").value_name("USER_ID").help("指定目标 Android 用户"))
        .arg(Arg::new("dexopt").long("dexopt-compiler-filter").value_name("FILTER").help("指定 dexopt 编译过滤器"))
        .arg(Arg::new("instant").long("instant").action(ArgAction::SetTrue).help("作为免安装应用 (Instant App) 安装"))
        .arg(Arg::new("no_streaming").long("no-streaming").action(ArgAction::SetTrue).help("先推送 APK 再分步安装"))
        .arg(Arg::new("streaming").long("streaming").action(ArgAction::SetTrue).help("强制流式安装"))
        .arg(Arg::new("fastdeploy").long("fastdeploy").action(ArgAction::SetTrue).help("启用 fast deploy"))
        .arg(Arg::new("deprecated_fastdeploy").long("deprecated-fastdeploy").action(ArgAction::SetTrue).hide(true))
        .arg(Arg::new("no_fastdeploy").long("no-fastdeploy").action(ArgAction::SetTrue).help("禁用 fast deploy"))
        .arg(Arg::new("force_agent").long("force-agent").action(ArgAction::SetTrue).help("强制更新 fast deploy agent"))
        .arg(Arg::new("date_check_agent").long("date-check-agent").action(ArgAction::SetTrue).hide(true))
        .arg(Arg::new("version_check_agent").long("version-check-agent").action(ArgAction::SetTrue).hide(true))
        .arg(Arg::new("local_agent").long("local-agent").action(ArgAction::SetTrue).hide(true));

    if allow_partial {
        cmd = cmd.arg(
            Arg::new("partial")
                .short('p')
                .action(ArgAction::SetTrue)
                .help("部分分包更新安装"),
        );
    }

    cmd.arg(
        Arg::new("apk")
            .value_name("APK")
            .num_args(1..)
            .value_hint(ValueHint::FilePath)
            .add(file_completer(preferred_exts))
            .help("本地 APK/APEX 文件路径"),
    )
}

fn build_transfer_command(
    name: &'static str,
    about: &'static str,
    pos_name: &'static str,
    flags: &[(&'static str, Option<char>, &'static str)],
    completer: ArgValueCompleter,
) -> Command {
    let mut cmd = Command::new(name).about(about);
    for (id, short_ch, help) in flags {
        let mut arg = Arg::new(*id).action(ArgAction::SetTrue).help(*help);
        if let Some(ch) = short_ch {
            arg = arg.short(*ch);
        } else {
            arg = arg.long(*id);
        }
        cmd = cmd.arg(arg);
    }
    cmd.arg(
        Arg::new("compression")
            .short('z')
            .value_name("ALGORITHM")
            .add(static_completer(COMPRESSION_ALGOS))
            .help("指定传输压缩算法"),
    )
    .arg(
        Arg::new(pos_name)
            .value_name("PATH")
            .num_args(1..)
            .value_hint(ValueHint::AnyPath)
            .add(completer),
    )
}

fn build_local_file_command(
    name: &'static str,
    about: &'static str,
    arg_name: &'static str,
    hint: ValueHint,
    range: std::ops::RangeInclusive<usize>,
    completer: ArgValueCompleter,
) -> Command {
    Command::new(name).about(about).arg(
        Arg::new(arg_name)
            .value_name("PATH")
            .num_args(range)
            .value_hint(hint)
            .add(completer),
    )
}

fn build_backup_command() -> Command {
    Command::new("backup")
        .about("创建设备应用与数据备份文件")
        .arg(
            Arg::new("file")
                .short('f')
                .value_name("FILE")
                .value_hint(ValueHint::FilePath)
                .add(file_completer(BACKUP_EXTS))
                .help("本地备份文件路径 (默认 backup.ab)"),
        )
        .arg(
            Arg::new("packages")
                .value_name("PACKAGE")
                .num_args(0..)
                .add(ArgValueCompleter::new(complete_packages)),
        )
}

fn build_sync_command() -> Command {
    Command::new("sync")
        .about("同步 $ANDROID_PRODUCT_OUT 编译产物到设备")
        .arg(Arg::new("list").short('l').action(ArgAction::SetTrue).help("仅列出待同步文件"))
        .arg(Arg::new("dry_run").short('n').action(ArgAction::SetTrue).help("演练模式"))
        .arg(Arg::new("quiet").short('q').action(ArgAction::SetTrue).help("静默模式"))
        .arg(Arg::new("no_compress").short('Z').action(ArgAction::SetTrue).help("禁用压缩"))
        .arg(
            Arg::new("compression")
                .short('z')
                .value_name("ALGORITHM")
                .add(static_completer(COMPRESSION_ALGOS)),
        )
        .arg(
            Arg::new("partition")
                .value_name("PARTITION")
                .num_args(0..=1)
                .add(static_completer(SYNC_PARTITIONS)),
        )
}

fn build_logcat_command() -> Command {
    Command::new("logcat")
        .about("查看设备实时日志（支持终端自动彩色高亮）")
        .arg(Arg::new("dump").short('d').action(ArgAction::SetTrue).help("转储当前日志后退出"))
        .arg(Arg::new("clear").short('c').action(ArgAction::SetTrue).help("清空设备日志缓冲区"))
        .arg(Arg::new("size").short('g').action(ArgAction::SetTrue).help("显示环形缓冲区大小"))
        .arg(Arg::new("silent").short('s').action(ArgAction::SetTrue).help("默认静默过滤"))
        .arg(Arg::new("no_color").long("no-color").action(ArgAction::SetTrue).help("禁用终端 ANSI 高亮"))
        .arg(Arg::new("set_size").short('G').value_name("SIZE").help("设置缓冲区大小"))
        .arg(Arg::new("format").short('v').value_name("FORMAT").add(static_completer(LOGCAT_FORMATS)))
        .arg(Arg::new("buffer").short('b').value_name("BUFFER").add(static_completer(LOGCAT_BUFFERS)))
        .arg(Arg::new("tail_count").short('t').value_name("COUNT"))
        .arg(Arg::new("tail_since").short('T').value_name("COUNT"))
        .arg(Arg::new("regex").short('e').value_name("EXPR"))
        .arg(Arg::new("file").short('f').value_name("REMOTE_FILE"))
        .arg(Arg::new("pid").long("pid").value_name("PID"))
        .arg(Arg::new("uid").long("uid").value_name("UID"))
}

fn build_port_forward_command(name: &'static str, about: &'static str) -> Command {
    Command::new(name)
        .about(about)
        .arg(Arg::new("list").long("list").action(ArgAction::SetTrue).help("列出当前映射"))
        .arg(Arg::new("no_rebind").long("no-rebind").action(ArgAction::SetTrue).help("端口已绑定时报错不覆盖"))
        .arg(Arg::new("remove").long("remove").value_name("ENDPOINT").help("移除指定端口映射"))
        .arg(Arg::new("remove_all").long("remove-all").action(ArgAction::SetTrue).help("移除全部端口映射"))
}

fn hide_subcommands_and_target_flags(mut cmd: Command, names: &[&str]) -> Command {
    for name in names {
        if cmd.get_subcommands().any(|sub| sub.get_name() == *name) {
            cmd = cmd.mut_subcommand(name, |sub| sub.hide(true));
        }
    }
    for flag in ["all", "pick", "device", "group", "target"] {
        if cmd.get_arguments().any(|arg| arg.get_id().as_str() == flag) {
            cmd = cmd.mut_arg(flag, |arg| arg.hide(true));
        }
    }
    cmd
}

fn apply_mode(cmd: Command, mode: CompletionMode) -> Command {
    const ADBX_ONLY_COMMANDS: &[&str] = &[
        "use",
        "unuse",
        "alias",
        "group",
        "wifi",
        "port",
        "install+",
        "current",
        "log",
        "mcp",
        "watch",
        "macro",
        "config",
        "history",
        "repl",
        "menu",
        "quick",
        "setup-adb",
        "update",
        "completions",
    ];
    const HOST_ONLY_COMMANDS: &[&str] = &[
        "use",
        "unuse",
        "alias",
        "group",
        "wifi",
        "port",
        "current",
        "mcp",
        "watch",
        "macro",
        "config",
        "history",
        "setup-adb",
        "update",
        "completions",
    ];

    match mode {
        CompletionMode::Normal => cmd,
        CompletionMode::NativeOnly => hide_subcommands_and_target_flags(cmd, ADBX_ONLY_COMMANDS),
        CompletionMode::AfterLeadingTarget => {
            hide_subcommands_and_target_flags(cmd, HOST_ONLY_COMMANDS)
                .arg(Arg::new("stream").long("stream").action(ArgAction::SetTrue).help("多机输出实时流式打印"))
                .arg(Arg::new("grouped").long("grouped").action(ArgAction::SetTrue).help("按设备分组输出"))
                .arg(Arg::new("jobs").short('j').long("jobs").value_name("N").help("最大并发设备数"))
                .arg(Arg::new("timeout").long("timeout").value_name("SECS").help("单台设备执行超时秒数"))
                .arg(Arg::new("yes").short('y').long("yes").action(ArgAction::SetTrue).help("跳过批量高危确认"))
                .arg(Arg::new("no_color").long("no-color").action(ArgAction::SetTrue).help("禁用多机彩色前缀"))
                .arg(Arg::new("json").long("json").action(ArgAction::SetTrue).help("输出结构化 JSON"))
        }
    }
}

fn complete_with_context(
    cmd: Command,
    args: &[OsString],
    index: usize,
    current_dir: Option<&Path>,
    zsh_native_files: bool,
) -> std::io::Result<Vec<CompletionCandidate>> {
    let original_args: Vec<String> = args
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let normalized = normalize_completion_args(args, index);
    let norm_strings: Vec<String> = normalized
        .args
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();

    let _guard = ContextGuard::push(CompletionContext {
        original_args,
        norm_args: norm_strings,
        norm_index: normalized.index,
        current_dir: current_dir.map(Path::to_path_buf),
        zsh_native_files,
    });

    if let Some(direct) = normalized.direct_candidates {
        return Ok(direct);
    }

    let mut effective_cmd = apply_mode(cmd, normalized.mode);
    effective_cmd.build();

    let mut candidates = clap_complete::engine::complete(
        &mut effective_cmd,
        normalized.args.clone(),
        normalized.index,
        current_dir,
    )?;

    let current_word = normalized
        .args
        .get(normalized.index)
        .map(|s| s.to_string_lossy())
        .unwrap_or_default();
    if !current_word.starts_with('-')
        && should_suppress_options_at_positional(&effective_cmd, &normalized.args, normalized.index)
    {
        candidates.retain(|c| !c.get_id().is_some_and(|id| id.starts_with("arg::")));
    }

    Ok(candidates)
}

fn normalize_completion_args(args: &[OsString], index: usize) -> NormalizedInput {
    let mut norm = args.to_vec();
    let mut norm_index = index;
    if norm.len() <= 1 || norm_index == 0 {
        return NormalizedInput {
            args: norm,
            index: norm_index,
            mode: CompletionMode::Normal,
            direct_candidates: None,
        };
    }

    let arg1 = norm[1].to_string_lossy().into_owned();

    // 1. `adbx -- <adb args...>` 原生透传逃生舱
    if arg1 == "--" && norm_index >= 2 {
        norm.remove(1);
        norm_index -= 1;
        strip_wait_for_prefix(&mut norm, &mut norm_index);
        return NormalizedInput {
            args: norm,
            index: norm_index,
            mode: CompletionMode::NativeOnly,
            direct_candidates: None,
        };
    }

    // 2. 原生 adb 全局参数直通（`-s` / `-d` / `-e` / `-t` / `-H` / `-P` / `-L` / `--one-device`）
    if is_native_global_flag(&arg1) {
        let mut i = 1usize;
        while i < norm_index {
            let tok = norm[i].to_string_lossy();
            if matches!(tok.as_ref(), "-a" | "-d" | "-e" | "--exit-on-write-error") {
                i += 1;
            } else if let Some(value_flag) = split_native_value_flag(&tok) {
                match value_flag {
                    NativeValueFlag::Attached => i += 1,
                    NativeValueFlag::NeedsValue(flag_name) => {
                        if i + 1 == norm_index {
                            let current = norm[norm_index].as_os_str();
                            let candidates = if matches!(flag_name, "-s" | "--one-device") {
                                complete_serials(current)
                            } else {
                                Vec::new()
                            };
                            return NormalizedInput {
                                args: norm,
                                index: norm_index,
                                mode: CompletionMode::NativeOnly,
                                direct_candidates: Some(candidates),
                            };
                        }
                        i += 2;
                    }
                }
            } else {
                break;
            }
        }
        if i > 1 {
            norm.drain(1..i);
            norm_index -= i - 1;
            strip_wait_for_prefix(&mut norm, &mut norm_index);
            return NormalizedInput {
                args: norm,
                index: norm_index,
                mode: CompletionMode::NativeOnly,
                direct_candidates: None,
            };
        }
    }

    // 3. `@target` 自身补全（`adbx @<Tab>`）
    if norm_index == 1 && arg1.starts_with('@') {
        return NormalizedInput {
            args: norm,
            index: norm_index,
            mode: CompletionMode::Normal,
            direct_candidates: Some(complete_at_targets(&arg1)),
        };
    }

    // 4. 前置目标选择 + 可选广播参数（`--all`, `--pick`, `--device`, `--group`, `--target`, `@...`）
    let target_end = if matches!(arg1.as_str(), "--all" | "--pick")
        || arg1.starts_with('@')
        || arg1.starts_with("--device=")
        || arg1.starts_with("--group=")
        || arg1.starts_with("--target=")
    {
        if norm_index < 2 {
            None
        } else {
            Some(2usize)
        }
    } else if matches!(arg1.as_str(), "--device" | "--group" | "--target") {
        if norm_index < 3 {
            None
        } else {
            Some(3usize)
        }
    } else {
        None
    };

    if let Some(start) = target_end {
        let mut pos = start;
        while pos < norm_index {
            let tok = norm[pos].to_string_lossy();
            match tok.as_ref() {
                "--stream" | "--grouped" | "--group" | "-y" | "--yes" | "--no-color" | "--json" => {
                    pos += 1;
                }
                "-j" | "--jobs" | "--timeout" => {
                    if pos + 1 == norm_index {
                        return NormalizedInput {
                            args: norm,
                            index: norm_index,
                            mode: CompletionMode::AfterLeadingTarget,
                            direct_candidates: Some(Vec::new()),
                        };
                    }
                    pos += 2;
                }
                "--" => {
                    pos += 1;
                    break;
                }
                _ => break,
            }
        }
        norm.drain(1..pos);
        norm_index -= pos - 1;
        let mode = if norm_index == 1 {
            CompletionMode::AfterLeadingTarget
        } else {
            strip_wait_for_prefix(&mut norm, &mut norm_index);
            CompletionMode::Normal
        };
        return NormalizedInput {
            args: norm,
            index: norm_index,
            mode,
            direct_candidates: None,
        };
    }

    strip_wait_for_prefix(&mut norm, &mut norm_index);
    NormalizedInput {
        args: norm,
        index: norm_index,
        mode: CompletionMode::Normal,
        direct_candidates: None,
    }
}

fn strip_wait_for_prefix(norm: &mut Vec<OsString>, norm_index: &mut usize) {
    if *norm_index >= 2 && norm.len() > 2 {
        let first = norm[1].to_string_lossy();
        if first.starts_with("wait-for-") && adb::is_native_command(&first) {
            norm.remove(1);
            *norm_index -= 1;
        }
    }
}

fn is_native_global_flag(tok: &str) -> bool {
    matches!(
        tok,
        "-a" | "-d"
            | "-e"
            | "-s"
            | "-t"
            | "-H"
            | "-P"
            | "-L"
            | "--one-device"
            | "--exit-on-write-error"
    ) || tok.starts_with("--one-device=")
        || ["-s", "-t", "-H", "-P", "-L"]
            .iter()
            .any(|p| tok.starts_with(p) && tok.len() > p.len())
}

enum NativeValueFlag<'a> {
    Attached,
    NeedsValue(&'a str),
}

fn split_native_value_flag(tok: &str) -> Option<NativeValueFlag<'_>> {
    if matches!(tok, "-s" | "-t" | "-H" | "-P" | "-L" | "--one-device") {
        return Some(NativeValueFlag::NeedsValue(tok));
    }
    if tok.starts_with("--one-device=")
        || ["-s", "-t", "-H", "-P", "-L"]
            .iter()
            .any(|p| tok.starts_with(p) && tok.len() > p.len())
    {
        return Some(NativeValueFlag::Attached);
    }
    None
}

fn should_suppress_options_at_positional(
    cmd: &Command,
    args: &[OsString],
    index: usize,
) -> bool {
    if index < 2 || args.len() <= 1 {
        return false;
    }

    let mut current_cmd = cmd;
    let mut pos_index = 1usize;
    let mut pos_count_in_current = 0usize;
    let mut is_escaped = false;
    let mut taking_opt: Option<&Arg> = None;
    let mut opt_count = 0usize;

    for arg_os in args.iter().take(index).skip(1) {
        let s = arg_os.to_string_lossy();
        if let Some(opt) = taking_opt {
            let max = opt.get_num_args().map(|r| r.max_values()).unwrap_or(1);
            opt_count += 1;
            if opt_count >= max {
                taking_opt = None;
                opt_count = 0;
            }
            continue;
        }
        if !is_escaped && s == "--" {
            is_escaped = true;
            continue;
        }
        if let Some(sub) = current_cmd.find_subcommand(s.as_ref()) {
            current_cmd = sub;
            pos_index = 1;
            pos_count_in_current = 0;
            continue;
        }
        if !is_escaped && s.starts_with("--") {
            if let Some(flag) = s.strip_prefix("--") {
                let (name, has_val) = match flag.split_once('=') {
                    Some((k, _)) => (k, true),
                    None => (flag, false),
                };
                if let Some(opt) = current_cmd.get_arguments().find(|a| {
                    a.get_long_and_visible_aliases()
                        .is_some_and(|v| v.contains(&name))
                }) {
                    if !has_val && opt.get_num_args().is_some_and(|r| r.takes_values()) {
                        taking_opt = Some(opt);
                        opt_count = 0;
                    }
                    continue;
                }
            }
            if !positional_allows_hyphen(current_cmd, pos_index) {
                continue;
            }
        } else if !is_escaped && s.starts_with('-') && s.len() > 1 {
            let mut matched_any = false;
            let mut chars = s[1..].chars();
            while let Some(ch) = chars.next() {
                if let Some(opt) = current_cmd.get_arguments().find(|a| {
                    a.get_short_and_visible_aliases()
                        .is_some_and(|v| v.contains(&ch))
                }) {
                    matched_any = true;
                    if opt.get_num_args().is_some_and(|r| r.takes_values()) {
                        if chars.next().is_none() {
                            taking_opt = Some(opt);
                            opt_count = 0;
                        }
                        break;
                    }
                }
            }
            if matched_any || !positional_allows_hyphen(current_cmd, pos_index) {
                continue;
            }
        }

        let pos_arg = current_cmd
            .get_positionals()
            .find(|p| p.get_index() == Some(pos_index));
        let max = pos_arg
            .and_then(|a| a.get_num_args().map(|r| r.max_values()))
            .unwrap_or(1);
        pos_count_in_current += 1;
        if pos_count_in_current >= max {
            pos_index += 1;
            pos_count_in_current = 0;
        }
    }

    if current_cmd.get_name() == cmd.get_name()
        || current_cmd.get_name() == "uninstall"
        || taking_opt.is_some()
    {
        return false;
    }

    current_cmd.get_positionals().any(|p| {
        p.get_index() == Some(pos_index)
            && (p.get::<ArgValueCompleter>().is_some()
                || p.get_value_hint() != ValueHint::Unknown)
    })
}

fn positional_allows_hyphen(cmd: &Command, pos_index: usize) -> bool {
    cmd.get_positionals()
        .find(|p| p.get_index() == Some(pos_index))
        .is_some_and(|p| p.is_allow_hyphen_values_set())
}

fn current_working_dir() -> Option<PathBuf> {
    COMPLETION_CTX
        .with(|slot| slot.borrow().as_ref().and_then(|ctx| ctx.current_dir.clone()))
        .or_else(|| std::env::current_dir().ok())
}

fn raw_completion_args() -> Vec<String> {
    if let Some(args) = COMPLETION_CTX.with(|slot| {
        slot.borrow()
            .as_ref()
            .map(|ctx| ctx.original_args.clone())
    }) {
        return args;
    }
    let all_args: Vec<String> = std::env::args().collect();
    match all_args.iter().position(|a| a == "--") {
        Some(idx) => all_args[idx + 1..].to_vec(),
        None => all_args,
    }
}

fn normalized_completion_args() -> (Vec<String>, usize) {
    if let Some(pair) = COMPLETION_CTX.with(|slot| {
        slot.borrow()
            .as_ref()
            .map(|ctx| (ctx.norm_args.clone(), ctx.norm_index))
    }) {
        return pair;
    }
    let raw = raw_completion_args();
    let idx = raw.len().saturating_sub(1);
    (raw, idx)
}

pub fn file_completer(preferred_exts: &'static [&'static str]) -> ArgValueCompleter {
    ArgValueCompleter::new(move |current: &OsStr| {
        let prefix = current.to_string_lossy();
        complete_local_paths(prefix.as_ref(), false, preferred_exts)
    })
}

pub fn static_completer(items: &'static [(&'static str, &'static str)]) -> ArgValueCompleter {
    ArgValueCompleter::new(move |current: &OsStr| complete_static_list(current, items))
}

fn complete_static_list(
    current: &OsStr,
    items: &[(&str, &str)],
) -> Vec<CompletionCandidate> {
    let prefix = current.to_string_lossy();
    items
        .iter()
        .enumerate()
        .filter(|(_, (val, _))| val.starts_with(prefix.as_ref()))
        .map(|(idx, (val, help))| {
            CompletionCandidate::new(*val)
                .help(Some((*help).to_string().into()))
                .display_order(Some(idx))
        })
        .collect()
}

pub fn complete_apk_files(current: &OsStr) -> Vec<CompletionCandidate> {
    complete_local_paths(current.to_string_lossy().as_ref(), false, APK_EXTS)
}

pub fn complete_toml_files(current: &OsStr) -> Vec<CompletionCandidate> {
    complete_local_paths(current.to_string_lossy().as_ref(), false, TOML_EXTS)
}

pub fn complete_history_export_files(current: &OsStr) -> Vec<CompletionCandidate> {
    complete_local_paths(
        current.to_string_lossy().as_ref(),
        false,
        HISTORY_EXPORT_EXTS,
    )
}

pub fn complete_local_dirs(current: &OsStr) -> Vec<CompletionCandidate> {
    complete_local_paths(current.to_string_lossy().as_ref(), true, &[])
}

pub fn complete_log_levels(current: &OsStr) -> Vec<CompletionCandidate> {
    complete_static_list(
        current,
        &[
            ("V", "Verbose（全部日志）"),
            ("D", "Debug（调试及以上）"),
            ("I", "Info（信息及以上）"),
            ("W", "Warn（警告及以上）"),
            ("E", "Error（错误及以上）"),
            ("F", "Fatal（致命错误）"),
        ],
    )
}

pub fn complete_reboot_modes(current: &OsStr) -> Vec<CompletionCandidate> {
    complete_static_list(
        current,
        &[
            ("bootloader", "重启进入 Bootloader / Fastboot 模式"),
            ("recovery", "重启进入 Recovery 模式"),
            ("fastboot", "重启进入 Fastbootd 用户态模式"),
            ("sideload", "重启进入 Recovery Sideload 模式"),
            ("sideload-auto-reboot", "Sideload 刷包完成后自动重启"),
            ("edl", "重启进入高通 EDL 紧急下载模式"),
        ],
    )
}

pub fn complete_port_directions(current: &OsStr) -> Vec<CompletionCandidate> {
    complete_static_list(
        current,
        &[
            ("reverse", "设备端端口反向映射到宿主机（如 8081 Metro）"),
            ("forward", "宿主机端口正向转发到设备"),
        ],
    )
}

pub fn complete_groups(current: &OsStr) -> Vec<CompletionCandidate> {
    let prefix = current.to_string_lossy();
    let Ok(st) = Store::load() else {
        return Vec::new();
    };
    st.list_groups()
        .iter()
        .filter(|(grp, _)| grp.starts_with(prefix.as_ref()))
        .map(|(grp, members)| {
            CompletionCandidate::new(grp)
                .help(Some(format!("设备分组 ({})", members.join(", ")).into()))
        })
        .collect()
}

pub fn complete_macros(current: &OsStr) -> Vec<CompletionCandidate> {
    let prefix = current.to_string_lossy();
    let Ok(st) = Store::load() else {
        return Vec::new();
    };
    st.list_macros()
        .iter()
        .filter(|(name, _)| name.starts_with(prefix.as_ref()))
        .map(|(name, args)| {
            CompletionCandidate::new(name)
                .help(Some(format!("自定义宏: adb {}", args.join(" ")).into()))
        })
        .collect()
}

pub fn complete_quick_actions(current: &OsStr) -> Vec<CompletionCandidate> {
    let prefix = current.to_string_lossy();
    let mut out = complete_static_list(
        current,
        &[
            ("screenshot", "一键截屏并拉取到当前目录"),
            ("top-activity", "查看当前前台 Activity / 顶层窗口"),
            ("clear-restart", "清空指定应用数据并重新启动"),
            ("meminfo", "查看应用或系统内存占用"),
            ("wifi-adb", "将当前 USB 设备切为 5555 无线调试"),
        ],
    );
    if let Ok(st) = Store::load() {
        let mut order = out.len();
        for (name, args) in st.list_macros() {
            if name.starts_with(prefix.as_ref()) {
                out.push(
                    CompletionCandidate::new(name)
                        .help(Some(format!("自定义宏: adb {}", args.join(" ")).into()))
                        .display_order(Some(order)),
                );
                order += 1;
            }
        }
    }
    out
}

pub fn complete_serials(current: &OsStr) -> Vec<CompletionCandidate> {
    let prefix = current.to_string_lossy();
    let store = Store::load().ok();
    cache::get_devices_fast()
        .into_iter()
        .filter(|d| d.serial.starts_with(prefix.as_ref()))
        .map(|d| {
            let alias = store
                .as_ref()
                .and_then(|st| st.alias_for(&d.serial))
                .map(|a| format!("{a} / "))
                .unwrap_or_default();
            CompletionCandidate::new(d.serial)
                .help(Some(format!("{alias}{} [{}]", d.model, d.state).into()))
        })
        .collect()
}

fn collect_target_candidates(clean_prefix: &str, at_prefix: bool) -> Vec<CompletionCandidate> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let store = Store::load().ok();
    let devices = cache::get_devices_fast();
    let fmt = |s: &str| if at_prefix { format!("@{s}") } else { s.to_string() };

    if "all".starts_with(clean_prefix) && seen.insert("all".to_string()) {
        out.push(
            CompletionCandidate::new(fmt("all")).help(Some("全部在线设备并行模式".into())),
        );
    }
    if at_prefix && "pick".starts_with(clean_prefix) && seen.insert("pick".to_string()) {
        out.push(
            CompletionCandidate::new("@pick").help(Some("交互式多选设备并行模式".into())),
        );
    }

    if let Some(st) = &store {
        for (grp, members) in st.list_groups() {
            if grp.starts_with(clean_prefix) && seen.insert(grp.clone()) {
                out.push(
                    CompletionCandidate::new(fmt(grp))
                        .help(Some(format!("设备分组 ({})", members.join(", ")).into())),
                );
            }
        }
    }

    for d in &devices {
        if let Some(st) = &store {
            if let Some(alias) = st.alias_for(&d.serial) {
                if alias.starts_with(clean_prefix) && seen.insert(alias.to_string()) {
                    out.push(
                        CompletionCandidate::new(fmt(alias))
                            .help(Some(format!("{} ({})", d.model, d.serial).into())),
                    );
                }
            }
        }
        if d.serial.starts_with(clean_prefix) && seen.insert(d.serial.clone()) {
            out.push(
                CompletionCandidate::new(fmt(&d.serial))
                    .help(Some(format!("{} [{}]", d.model, d.state).into())),
            );
        }
    }

    out
}

fn complete_at_targets(prefix: &str) -> Vec<CompletionCandidate> {
    collect_target_candidates(prefix.trim_start_matches('@'), true)
}

/// 动态补全 `all`、已配置设备分组、在线设备别名与序列号
pub fn complete_devices(current: &OsStr) -> Vec<CompletionCandidate> {
    collect_target_candidates(current.to_string_lossy().as_ref(), false)
}

pub fn complete_packages(current: &OsStr) -> Vec<CompletionCandidate> {
    let prefix = current.to_string_lossy();
    let serial = resolve_completion_serial();
    let Some(serial) = serial else {
        return Vec::new();
    };

    cache::get_packages_fast(&serial)
        .into_iter()
        .filter(|pkg| pkg.starts_with(prefix.as_ref()))
        .map(CompletionCandidate::new)
        .collect()
}

fn resolve_completion_serial() -> Option<String> {
    let store = Store::load().ok();
    let devices = cache::get_devices_fast();
    let online: Vec<_> = devices.into_iter().filter(|d| d.state == "device").collect();

    let to_device_infos = || -> Vec<adb::DeviceInfo> {
        online
            .iter()
            .map(|d| adb::DeviceInfo {
                serial: d.serial.clone(),
                state: d.state.clone(),
                model: d.model.clone(),
            })
            .collect()
    };

    let raw = raw_completion_args();
    let refs: Vec<&str> = raw.iter().map(|s| s.as_str()).collect();
    if let Some(explicit) = extract_cli_target_from_args(&refs) {
        if let Some(st) = &store {
            return st.resolve_input_to_serial(&explicit, &to_device_infos()).ok();
        }
        return online
            .iter()
            .find(|d| d.serial == explicit)
            .map(|d| d.serial.clone());
    }

    if let Some(group_name) = extract_cli_group_from_args(&refs) {
        if let Some(st) = &store {
            if let Ok(members) = st.expand_group_online(&group_name, &to_device_infos()) {
                if members.len() == 1 {
                    return Some(members[0].serial.clone());
                }
            }
        }
        return None;
    }

    if let Ok(env_dev) = std::env::var("ADBX_DEVICE") {
        let trimmed = env_dev.trim();
        if !trimmed.is_empty() {
            if let Some(st) = &store {
                for d in &online {
                    if st.alias_for(&d.serial) == Some(trimmed) || d.serial == trimmed {
                        return Some(d.serial.clone());
                    }
                }
            }
            return None;
        }
    }

    if let Some(st) = &store {
        let sid = session::current_session_id();
        if let Some(locked) = st.session_target(&sid).ok()? {
            let serial = locked.single_serial()?;
            return online
                .iter()
                .any(|d| d.serial == serial)
                .then(|| serial.to_owned());
        }
    }

    if online.len() == 1 {
        Some(online[0].serial.clone())
    } else {
        None
    }
}

/// 宿主机 Tab 动态补全 `adbx shell <命令> <远端路径>`（如 `adbx shell cat /proc/asound/`）
pub fn complete_shell_args(current: &OsStr) -> Vec<CompletionCandidate> {
    let prefix = current.to_string_lossy();
    if prefix.contains('/') || prefix.starts_with('.') || is_after_shell_command_arg() {
        let Some(serial) = resolve_completion_serial() else {
            return Vec::new();
        };
        return complete_remote_paths(&serial, prefix.as_ref(), false);
    }

    const SHELL_CMDS: &[(&str, &str)] = &[
        ("cat", "查看远端文件内容"),
        ("ls", "列出远端目录内容"),
        ("cd", "切换目录"),
        ("getprop", "读取 Android 系统属性"),
        ("dumpsys", "导出系统服务状态"),
        ("pm", "包管理器 (pm list / pm path)"),
        ("am", "Activity 管理器 (am start / force-stop)"),
        ("settings", "读写系统设置"),
        ("logcat", "查看设备日志"),
        ("dmesg", "查看内核日志"),
        ("ps", "查看进程列表"),
        ("top", "查看进程资源占用"),
        ("ip", "查看网络接口"),
        ("wm", "窗口管理器 (wm size / density)"),
        ("df", "查看磁盘分区空间"),
        ("uname", "查看内核版本信息"),
        ("tinymix", "查看/设置音频混音器"),
        ("tinyplay", "播放 WAV 音频测试"),
        ("input", "模拟按键/触摸输入"),
        ("svc", "控制 Wi-Fi/USB/电源等服务"),
        ("find", "查找远端文件"),
        ("grep", "过滤文本"),
        ("mount", "查看或挂载文件系统"),
        ("id", "查看当前用户权限"),
        ("pidof", "查询进程 PID"),
        ("--raw", "直接进入原生 adb shell PTY"),
    ];

    SHELL_CMDS
        .iter()
        .filter(|(cmd, _)| cmd.starts_with(prefix.as_ref()))
        .map(|(cmd, desc)| CompletionCandidate::new(*cmd).help(Some((*desc).into())))
        .collect()
}

fn complete_push_args(current: &OsStr) -> Vec<CompletionCandidate> {
    let prefix = current.to_string_lossy();
    let (norm_args, norm_index) = normalized_completion_args();
    let pos_count = count_transfer_positionals_before_cursor(&norm_args, norm_index);

    if pos_count == 0 {
        return complete_local_paths(prefix.as_ref(), false, &[]);
    }

    let mut out = Vec::new();
    let mut seen = HashSet::new();

    if prefix.starts_with('/') {
        if let Some(serial) = resolve_completion_serial() {
            for cand in complete_remote_paths(&serial, prefix.as_ref(), false) {
                let key = cand.get_value().to_string_lossy().into_owned();
                if seen.insert(key) {
                    out.push(cand);
                }
            }
        }
        if !zsh_native_files_enabled() || local_search_dir_exists(prefix.as_ref()) || out.is_empty() {
            for cand in complete_local_paths(prefix.as_ref(), false, &[]) {
                let key = cand.get_value().to_string_lossy().into_owned();
                if seen.insert(key) {
                    out.push(cand);
                }
            }
        }
        return reindex_display_order(out);
    }

    for cand in complete_local_paths(prefix.as_ref(), false, &[]) {
        let key = cand.get_value().to_string_lossy().into_owned();
        if seen.insert(key) {
            out.push(cand);
        }
    }
    if prefix.is_empty() {
        for (remote_hint, help) in [
            ("/sdcard/", "设备共享存储目录"),
            ("/data/local/tmp/", "设备临时调试目录"),
        ] {
            if seen.insert(remote_hint.to_string()) {
                out.push(CompletionCandidate::new(remote_hint).help(Some(help.into())));
            }
        }
    }
    reindex_display_order(out)
}

fn complete_pull_args(current: &OsStr) -> Vec<CompletionCandidate> {
    let prefix = current.to_string_lossy();
    let (norm_args, norm_index) = normalized_completion_args();
    let pos_count = count_transfer_positionals_before_cursor(&norm_args, norm_index);

    if pos_count == 0 {
        let Some(serial) = resolve_completion_serial() else {
            return Vec::new();
        };
        return complete_remote_paths(&serial, prefix.as_ref(), true);
    }

    if prefix.starts_with('/') && !local_search_dir_exists(prefix.as_ref()) {
        if let Some(serial) = resolve_completion_serial() {
            let remote = complete_remote_paths(&serial, prefix.as_ref(), true);
            if !remote.is_empty() {
                return remote;
            }
        }
    }

    complete_local_paths(prefix.as_ref(), false, &[])
}

fn local_search_dir_exists(token: &str) -> bool {
    let Some(cwd) = current_working_dir() else {
        return false;
    };
    let (dir_part, _) = split_local_path(token);
    resolve_local_search_dir(dir_part, &cwd).is_some_and(|dir| dir.is_dir())
}

fn count_transfer_positionals_before_cursor(args: &[String], index: usize) -> usize {
    let mut count = 0usize;
    let mut literal = false;
    let mut skip_next = false;

    for arg in args.iter().take(index).skip(2) {
        if skip_next {
            skip_next = false;
            continue;
        }
        if literal {
            count += 1;
            continue;
        }
        if arg == "--" {
            literal = true;
            continue;
        }
        if arg == "-z" {
            skip_next = true;
            continue;
        }
        if arg.starts_with('-') {
            continue;
        }
        count += 1;
    }
    count
}

fn reindex_display_order(items: Vec<CompletionCandidate>) -> Vec<CompletionCandidate> {
    items
        .into_iter()
        .enumerate()
        .map(|(idx, c)| c.display_order(Some(idx)))
        .collect()
}

fn is_after_shell_command_arg() -> bool {
    let raw = raw_completion_args();
    let refs: Vec<&str> = raw.iter().map(|s| s.as_str()).collect();
    has_command_before_current(&refs)
}

fn extract_cli_target_from_args(args: &[&str]) -> Option<String> {
    let arg1 = args.get(1).copied()?;
    let raw = if matches!(arg1, "--device" | "--target" | "-s") {
        args.get(2).copied()?
    } else if let Some(v) = arg1.strip_prefix("-s").filter(|s| !s.is_empty()) {
        v
    } else if let Some(v) = arg1
        .strip_prefix("--device=")
        .or_else(|| arg1.strip_prefix("--target="))
    {
        v
    } else {
        arg1.strip_prefix('@')?
    };
    let clean = raw.trim().trim_start_matches('@');
    if clean.is_empty() || clean == "all" || clean == "pick" || clean.contains(',') {
        None
    } else {
        Some(clean.to_string())
    }
}

fn extract_cli_group_from_args(args: &[&str]) -> Option<String> {
    let arg1 = args.get(1).copied()?;
    let raw = if arg1 == "--group" {
        args.get(2).copied()?
    } else {
        arg1.strip_prefix("--group=")?
    };
    let clean = raw.trim().trim_start_matches('@');
    (!clean.is_empty()).then(|| clean.to_string())
}

fn has_command_before_current(args: &[&str]) -> bool {
    let Some(shell_idx) = args.iter().position(|a| *a == "shell") else {
        return false;
    };
    let mut non_flag_tokens = 0usize;
    let mut skip_next = false;
    for tok in &args[shell_idx + 1..] {
        if skip_next {
            skip_next = false;
            continue;
        }
        if non_flag_tokens == 0 {
            if *tok == "-e" {
                skip_next = true;
                continue;
            }
            if matches!(*tok, "-n" | "-T" | "-t" | "-tt" | "-x") {
                continue;
            }
        }
        non_flag_tokens += 1;
        if non_flag_tokens >= 2 {
            return true;
        }
    }
    false
}

fn split_remote_path(token: &str) -> (&str, &str) {
    match token.rfind('/') {
        Some(idx) => (&token[..=idx], &token[idx + 1..]),
        None => ("", token),
    }
}

fn resolve_remote_dir(dir_part: &str) -> String {
    if dir_part.is_empty() {
        "/".to_string()
    } else if dir_part.starts_with('/') {
        dir_part.to_string()
    } else {
        format!("/{dir_part}")
    }
}

fn complete_remote_paths(
    serial: &str,
    token: &str,
    ensure_leading_slash: bool,
) -> Vec<CompletionCandidate> {
    let Ok(adb_path) = adb::find_adb_binary() else {
        return Vec::new();
    };
    let (dir_part, name_prefix) = split_remote_path(token);
    let list_dir = resolve_remote_dir(dir_part);
    let quoted_dir = format!("'{}'", list_dir.replace('\'', "'\\''"));
    let flags = if name_prefix.starts_with('.') {
        "-1ap"
    } else {
        "-1p"
    };
    let ls_cmd = format!("ls {flags} {quoted_dir} 2>/dev/null");

    let Ok(cap) = adb::run_captured_with_timeout(
        &adb_path,
        Some(serial),
        &["shell".into(), ls_cmd],
        2,
    ) else {
        return Vec::new();
    };
    if cap.exit_code != 0 && cap.stdout.is_empty() {
        return Vec::new();
    }

    let out_prefix = if ensure_leading_slash && !dir_part.starts_with('/') {
        format!("/{dir_part}")
    } else {
        dir_part.to_string()
    };

    String::from_utf8_lossy(&cap.stdout)
        .lines()
        .map(|l| l.trim_end_matches('\r').trim())
        .filter(|e| !e.is_empty() && *e != "./" && *e != "../" && e.starts_with(name_prefix))
        .enumerate()
        .map(|(idx, entry)| {
            CompletionCandidate::new(format!("{out_prefix}{entry}")).display_order(Some(idx))
        })
        .collect()
}

fn split_local_path(token: &str) -> (&str, &str) {
    let sep_idx = if cfg!(windows) {
        token.rfind(['/', '\\'])
    } else {
        token.rfind('/')
    };
    match sep_idx {
        Some(idx) => (&token[..=idx], &token[idx + 1..]),
        None => ("", token),
    }
}

fn resolve_local_search_dir(dir_part: &str, cwd: &Path) -> Option<PathBuf> {
    if dir_part.is_empty() {
        return Some(cwd.to_path_buf());
    }
    if dir_part == "~/" || (cfg!(windows) && dir_part == "~\\") {
        return dirs::home_dir();
    }
    if let Some(rest) = dir_part
        .strip_prefix("~/")
        .or_else(|| cfg!(windows).then(|| dir_part.strip_prefix("~\\")).flatten())
    {
        return dirs::home_dir().map(|home| home.join(rest));
    }
    let p = Path::new(dir_part);
    if p.is_absolute() {
        Some(p.to_path_buf())
    } else {
        Some(cwd.join(p))
    }
}

fn matches_preferred_ext(path: &Path, preferred_exts: &[&str]) -> bool {
    if preferred_exts.is_empty() {
        return false;
    }
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    preferred_exts
        .iter()
        .any(|wanted| ext.eq_ignore_ascii_case(wanted))
}

fn zsh_native_files_enabled() -> bool {
    COMPLETION_CTX.with(|slot| slot.borrow().as_ref().is_some_and(|ctx| ctx.zsh_native_files))
}

fn zsh_files_directive(dirs_only: bool, preferred_exts: &[&str]) -> String {
    if dirs_only {
        return format!("{ZSH_NATIVE_FILES_PREFIX}dirs:");
    }
    let glob = match preferred_exts {
        [] => String::new(),
        [single] => format!("*.{single}(-.)"),
        many => format!("*.({})(-.)", many.join("|")),
    };
    format!("{ZSH_NATIVE_FILES_PREFIX}files:{glob}")
}

fn complete_local_paths(
    token: &str,
    dirs_only: bool,
    preferred_exts: &[&str],
) -> Vec<CompletionCandidate> {
    if zsh_native_files_enabled() {
        return vec![CompletionCandidate::new(zsh_files_directive(
            dirs_only,
            preferred_exts,
        ))];
    }
    if token == "~" {
        return vec![CompletionCandidate::new("~/").display_order(Some(0))];
    }
    if token == ".." {
        return vec![CompletionCandidate::new("../").display_order(Some(0))];
    }
    let Some(cwd) = current_working_dir() else {
        return Vec::new();
    };
    let (dir_part, name_prefix) = split_local_path(token);
    let Some(search_dir) = resolve_local_search_dir(dir_part, &cwd) else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(&search_dir) else {
        return Vec::new();
    };

    let dir_sep = if cfg!(windows) && dir_part.contains('\\') && !dir_part.contains('/') {
        '\\'
    } else if cfg!(windows) && dir_part.is_empty() {
        std::path::MAIN_SEPARATOR
    } else {
        '/'
    };

    let mut preferred = Vec::<(String, bool)>::new();
    let mut dirs = Vec::<(String, bool)>::new();
    let mut others = Vec::<(String, bool)>::new();

    for entry in entries.filter_map(Result::ok) {
        let file_name = entry.file_name();
        let name = file_name.to_string_lossy();
        if !name.starts_with(name_prefix) {
            continue;
        }
        let path = entry.path();
        let is_dir = path.is_dir();
        if dirs_only && !is_dir {
            continue;
        }
        let hidden = name.starts_with('.');
        if is_dir {
            dirs.push((format!("{dir_part}{name}{dir_sep}"), hidden));
        } else {
            let value = format!("{dir_part}{name}");
            if matches_preferred_ext(&path, preferred_exts) {
                preferred.push((value, hidden));
            } else {
                others.push((value, hidden));
            }
        }
    }

    preferred.sort_by(|a, b| a.0.cmp(&b.0));
    dirs.sort_by(|a, b| a.0.cmp(&b.0));
    others.sort_by(|a, b| a.0.cmp(&b.0));

    let mut combined = Vec::with_capacity(preferred.len() + dirs.len() + others.len());
    if preferred_exts.is_empty() {
        combined.extend(dirs);
        combined.extend(others);
    } else {
        combined.extend(preferred);
        combined.extend(dirs);
        combined.extend(others);
    }

    if !name_prefix.starts_with('.') && combined.iter().any(|(_, hidden)| !*hidden) {
        combined.retain(|(_, hidden)| !*hidden);
    }

    combined
        .into_iter()
        .enumerate()
        .map(|(idx, (val, _hidden))| CompletionCandidate::new(val).display_order(Some(idx)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[derive(clap::Parser)]
    struct DummyRoot {
        #[arg(long)]
        all: bool,
        #[arg(long)]
        pick: bool,
        #[arg(long, add = ArgValueCompleter::new(complete_devices))]
        device: Option<String>,
        #[arg(long, add = ArgValueCompleter::new(complete_groups))]
        group: Option<String>,
        #[arg(long, hide = true, add = ArgValueCompleter::new(complete_devices))]
        target: Option<String>,
        #[command(subcommand)]
        sub: Option<DummySub>,
    }

    #[derive(clap::Subcommand)]
    enum DummySub {
        Devices {
            #[arg(long)]
            json: bool,
        },
        #[command(name = "install+")]
        InstallPlus {
            #[arg(value_hint = ValueHint::FilePath, add = ArgValueCompleter::new(complete_apk_files))]
            apk: String,
            #[arg(short, long)]
            launch: Option<String>,
        },
        Config {
            #[command(subcommand)]
            action: DummyConfig,
        },
        History {
            #[command(subcommand)]
            action: DummyHistory,
        },
        Uninstall {
            #[arg(long = "self")]
            self_uninstall: bool,
        },
        #[command(disable_help_flag = true)]
        Shell {
            #[arg(
                trailing_var_arg = true,
                allow_hyphen_values = true,
                add = ArgValueCompleter::new(complete_shell_args)
            )]
            args: Vec<String>,
        },
    }

    #[derive(clap::Subcommand)]
    enum DummyConfig {
        Import {
            #[arg(value_hint = ValueHint::FilePath, add = ArgValueCompleter::new(complete_toml_files))]
            file: String,
        },
    }

    #[derive(clap::Subcommand)]
    enum DummyHistory {
        Replay {
            #[arg(long, value_hint = ValueHint::DirPath, add = ArgValueCompleter::new(complete_local_dirs))]
            cwd: Option<PathBuf>,
        },
    }

    fn run_complete_with_zsh_native(
        args: &[&str],
        cwd: &Path,
        zsh_native_files: bool,
    ) -> Vec<String> {
        let os_args: Vec<OsString> = args.iter().map(OsString::from).collect();
        let index = os_args.len() - 1;
        complete_with_context(
            completion_command(DummyRoot::command()),
            &os_args,
            index,
            Some(cwd),
            zsh_native_files,
        )
        .unwrap()
        .into_iter()
        .map(|c| c.get_value().to_string_lossy().into_owned())
        .collect()
    }

    fn run_complete(args: &[&str], cwd: &Path) -> Vec<String> {
        run_complete_with_zsh_native(args, cwd, false)
    }

    #[test]
    fn emits_zsh_native_files_directive_for_tilde_and_local_paths() {
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(
            run_complete_with_zsh_native(&["adbx", "install", "-r", "~/wo"], tmp.path(), true),
            vec!["__ADBX_ZFILES__:files:*.(apk|apex|apks)(-.)"]
        );
        assert_eq!(
            run_complete_with_zsh_native(&["adbx", "history", "replay", "--cwd", "~/wo"], tmp.path(), true),
            vec!["__ADBX_ZFILES__:dirs:"]
        );
        assert_eq!(
            run_complete_with_zsh_native(&["adbx", "push", "~/wo"], tmp.path(), true),
            vec!["__ADBX_ZFILES__:files:"]
        );
    }

    #[test]
    fn splits_remote_path_and_resolves_dir() {
        assert_eq!(split_remote_path("/proc/asound/"), ("/proc/asound/", ""));
        assert_eq!(resolve_remote_dir("/proc/asound/"), "/proc/asound/");

        assert_eq!(split_remote_path("/proc/asound/c"), ("/proc/asound/", "c"));
        assert_eq!(split_remote_path("proc/asound/c"), ("proc/asound/", "c"));
        assert_eq!(resolve_remote_dir("proc/asound/"), "/proc/asound/");

        assert_eq!(split_remote_path("cards"), ("", "cards"));
        assert_eq!(resolve_remote_dir(""), "/");
    }

    #[test]
    fn detects_command_vs_argument_position_after_shell() {
        assert!(!has_command_before_current(&["adbx", "shell", ""]));
        assert!(!has_command_before_current(&["adbx", "shell", "cat"]));
        assert!(!has_command_before_current(&["adbx", "shell", "-t", ""]));
        assert!(has_command_before_current(&["adbx", "shell", "cat", ""]));
        assert!(has_command_before_current(&["adbx", "shell", "-t", "cat", ""]));
        assert!(has_command_before_current(&[
            "adbx",
            "shell",
            "cat",
            "/proc/asound/"
        ]));
    }

    #[test]
    fn extracts_explicit_device_from_completion_args() {
        assert_eq!(
            extract_cli_target_from_args(&["adbx", "--device", "pixel", "shell", "cat", "/proc/"]),
            Some("pixel".into())
        );
        assert_eq!(
            extract_cli_target_from_args(&["adbx", "--target=mi14", "shell", "ls"]),
            Some("mi14".into())
        );
        assert_eq!(
            extract_cli_target_from_args(&["adbx", "@pixel", "shell", "ls"]),
            Some("pixel".into())
        );
        assert_eq!(
            extract_cli_target_from_args(&["adbx", "-s", "DEV001", "pull", "/sdcard/"]),
            Some("DEV001".into())
        );
        assert_eq!(
            extract_cli_target_from_args(&["adbx", "-sDEV001", "pull", "/sdcard/"]),
            Some("DEV001".into())
        );
        assert_eq!(
            extract_cli_target_from_args(&["adbx", "--all", "shell", "ls"]),
            None
        );
    }

    #[test]
    fn completes_local_apk_paths_across_leading_targets_and_flags() {
        let tmp = tempfile::tempdir().unwrap();
        let release_dir = tmp
            .path()
            .join("apps/android/app/build/outputs/apk/release");
        std::fs::create_dir_all(&release_dir).unwrap();
        std::fs::write(release_dir.join("output-metadata.json"), "{}").unwrap();
        std::fs::write(release_dir.join("app-arm64-v8a-release.apk"), "apk").unwrap();
        std::fs::write(tmp.path().join("README.md"), "readme").unwrap();
        std::fs::write(tmp.path().join(".hidden.apk"), "hidden").unwrap();
        std::fs::write(tmp.path().join("devices.toml"), "").unwrap();

        // `adbx install -r <Tab>` returns directories & files cleanly without option clutter,
        // and hides dotfiles when prefix does not start with `.`.
        let apps_dir = format!("apps{}", std::path::MAIN_SEPARATOR);
        let root_items = run_complete(&["adbx", "install", "-r", ""], tmp.path());
        assert_eq!(root_items, vec![apps_dir.as_str(), "README.md", "devices.toml"]);

        // `adbx install -r .` reveals hidden files matching `.`.
        let hidden_items = run_complete(&["adbx", "install", "-r", "."], tmp.path());
        assert_eq!(hidden_items, vec![".hidden.apk"]);

        // Nested directory completion prioritizes `.apk` ahead of `.json` metadata.
        let nested_prefix = "apps/android/app/build/outputs/apk/release/";
        let nested_items = run_complete(&["adbx", "install", "-r", nested_prefix], tmp.path());
        assert_eq!(
            nested_items,
            vec![
                "apps/android/app/build/outputs/apk/release/app-arm64-v8a-release.apk",
                "apps/android/app/build/outputs/apk/release/output-metadata.json",
            ]
        );

        // Bundled short flags (`-rgd`), value options (`--abi`), leading target variants, and `--` all work.
        for cmd in [
            &["adbx", "install", "-rgd", "apps/"][..],
            &["adbx", "install", "--abi", "arm64-v8a", "-r", "apps/"][..],
            &["adbx", "--device", "pixel", "install", "-r", "apps/"][..],
            &["adbx", "@pixel", "install", "-r", "apps/"][..],
            &["adbx", "--all", "--stream", "-j", "4", "install", "-r", "apps/"][..],
            &["adbx", "--", "install", "-r", "apps/"][..],
            &["adbx", "-s", "DEV001", "install", "-r", "apps/"][..],
            &["adbx", "wait-for-device", "install", "-r", "apps/"][..],
            &["adbx", "install+", "apps/"][..],
        ] {
            assert_eq!(run_complete(cmd, tmp.path()), vec!["apps/android/"], "{cmd:?}");
        }

        // Typing `-` still exposes install flags, and after `install+ <apk>` flags appear.
        let install_flags = run_complete(&["adbx", "install", "-"], tmp.path());
        assert!(install_flags.contains(&"-r".to_string()));
        assert!(install_flags.contains(&"--abi".to_string()));

        let after_apk = run_complete(&["adbx", "install+", "app.apk", ""], tmp.path());
        assert!(after_apk.contains(&"--launch".to_string()));

        // Built-in config/history file & dir completions.
        let cfg_items = run_complete(&["adbx", "config", "import", ""], tmp.path());
        assert_eq!(cfg_items[0], "devices.toml");

        let dir_items = run_complete(&["adbx", "history", "replay", "--cwd", ""], tmp.path());
        assert_eq!(dir_items, vec![apps_dir]);
    }

    #[test]
    fn completes_push_positions_and_broadcast_options() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("out")).unwrap();
        std::fs::write(tmp.path().join("app.apk"), "apk").unwrap();
        let out_dir = format!("out{}", std::path::MAIN_SEPARATOR);

        // First positional of `push` is strictly local files/dirs without option spam.
        let push_src = run_complete(&["adbx", "push", ""], tmp.path());
        assert_eq!(push_src, vec![out_dir.as_str(), "app.apk"]);

        // Second positional of `push` includes local paths and common Android destination roots.
        let push_dst = run_complete(&["adbx", "push", "app.apk", ""], tmp.path());
        assert!(push_dst.contains(&out_dir));
        assert!(push_dst.contains(&"/sdcard/".to_string()));
        assert!(push_dst.contains(&"/data/local/tmp/".to_string()));

        // `push -z <Tab>` completes compression algorithms.
        let push_algo = run_complete(&["adbx", "push", "-z", ""], tmp.path());
        assert!(push_algo.contains(&"lz4".to_string()));

        // Broadcast flags appear after leading target before subcommand.
        let bcast = run_complete(&["adbx", "--all", "--str"], tmp.path());
        assert_eq!(bcast, vec!["--stream"]);

        // `@` prefix suggests `@all` and `@pick`.
        let at = run_complete(&["adbx", "@"], tmp.path());
        assert!(at.contains(&"@all".to_string()));
        assert!(at.contains(&"@pick".to_string()));
    }

    #[test]
    fn static_completions_generate_for_all_shells_with_file_hints() {
        for shell in [
            clap_complete::Shell::Bash,
            clap_complete::Shell::Elvish,
            clap_complete::Shell::Fish,
            clap_complete::Shell::PowerShell,
            clap_complete::Shell::Zsh,
        ] {
            let mut buf = Vec::new();
            let mut cmd = completion_command(DummyRoot::command());
            clap_complete::generate(shell, &mut cmd, "adbx", &mut buf);
            let txt = String::from_utf8(buf).unwrap();
            assert!(!txt.is_empty(), "{shell:?}");
            if shell == clap_complete::Shell::Zsh {
                assert!(txt.contains("install)"), "missing install in zsh completion");
                assert!(txt.contains("_files"), "missing _files in zsh completion");
            }
        }
    }
}

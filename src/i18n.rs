//! UI strings and number formatting in English and Russian.
//! English is the default; Russian is picked when Windows' UI language is Russian, or by the user in Settings.

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Lang {
    En,
    Ru,
}

/// What the user chose in Settings.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LangPref {
    System,
    En,
    Ru,
}

impl LangPref {
    pub fn resolve(self) -> Lang {
        match self {
            LangPref::System => crate::win::system_lang(),
            LangPref::En => Lang::En,
            LangPref::Ru => Lang::Ru,
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            LangPref::System => "system",
            LangPref::En => "en",
            LangPref::Ru => "ru",
        }
    }

    pub fn from_key(s: &str) -> Self {
        match s {
            "en" => LangPref::En,
            "ru" => LangPref::Ru,
            _ => LangPref::System,
        }
    }
}

#[derive(Clone, Copy)]
pub enum Noun {
    Process,
    Group,
    Container,
    Thread,
}

/// `fn name(self) -> &'static str` for a fixed string.
macro_rules! text {
    ($($name:ident => $en:expr, $ru:expr;)*) => {
        $(
            pub fn $name(self) -> &'static str {
                match self {
                    Lang::En => $en,
                    Lang::Ru => $ru,
                }
            }
        )*
    };
}

impl Lang {
    fn pick(self, en: String, ru: String) -> String {
        match self {
            Lang::En => en,
            Lang::Ru => ru,
        }
    }

    // -- numbers ----------------------------------------------------------------------------------

    fn thousands(self, n: u64) -> String {
        let sep = match self {
            Lang::En => ',',
            Lang::Ru => '\u{00A0}',
        };
        let s = n.to_string();
        let mut out = String::new();
        for (i, ch) in s.chars().enumerate() {
            if i > 0 && (s.len() - i) % 3 == 0 {
                out.push(sep);
            }
            out.push(ch);
        }
        out
    }

    fn decimal(self, s: String) -> String {
        match self {
            Lang::En => s,
            Lang::Ru => s.replace('.', ","),
        }
    }

    pub fn mb(self, v: f64) -> String {
        let unit = match self {
            Lang::En => "MB",
            Lang::Ru => "МБ",
        };
        format!("{}\u{00A0}{unit}", self.thousands(v.round().max(0.0) as u64))
    }

    pub fn gb_short(self, v_mb: f64) -> String {
        self.decimal(format!("{:.1}", v_mb / 1024.0))
    }

    pub fn gb(self, v_mb: f64) -> String {
        let unit = match self {
            Lang::En => "GB",
            Lang::Ru => "ГБ",
        };
        format!("{}\u{00A0}{unit}", self.gb_short(v_mb))
    }

    pub fn pct(self, v: f64) -> String {
        if v < 0.05 { "0%".into() } else { self.decimal(format!("{v:.1}%")) }
    }

    /// "12 processes" / "12 процессов"
    pub fn count(self, n: usize, noun: Noun) -> String {
        let word = match self {
            Lang::En => {
                let (one, many) = match noun {
                    Noun::Process => ("process", "processes"),
                    Noun::Group => ("group", "groups"),
                    Noun::Container => ("container", "containers"),
                    Noun::Thread => ("thread", "threads"),
                };
                if n == 1 { one } else { many }
            }
            Lang::Ru => {
                let forms = match noun {
                    Noun::Process => ["процесс", "процесса", "процессов"],
                    Noun::Group => ["группе", "группах", "группах"],
                    Noun::Container => ["контейнер", "контейнера", "контейнеров"],
                    Noun::Thread => ["поток", "потока", "потоков"],
                };
                let (m10, m100) = (n % 10, n % 100);
                if m10 == 1 && m100 != 11 {
                    forms[0]
                } else if (2..=4).contains(&m10) && !(12..=14).contains(&m100) {
                    forms[1]
                } else {
                    forms[2]
                }
            }
        };
        format!("{n} {word}")
    }

    // -- fixed strings ----------------------------------------------------------------------------

    text! {
        connecting => "Connecting to WSL…", "Подключаюсь к WSL…";
        vmmem_title => "VmmemWSL in Windows", "VmmemWSL в Windows";
        inside_wsl => "Memory inside WSL", "Память внутри WSL";
        cache_caption => "file cache — can be freed", "кэш файлов — можно вернуть";
        programs_caption => "used by programs", "заняли программы";
        legend_programs => "Programs", "Программы";
        legend_cache => "Cache", "Кэш";
        legend_held => "Not returned", "Не отдано";
        cpu_title => "WSL CPU", "ЦП WSL";
        search_hint => "Search: program, folder or command   (Ctrl+F)", "Поиск: программа, папка или команда   (Ctrl+F)";
        clear_search => "Clear search", "Очистить поиск";
        shutdown_btn => "Shut down WSL", "Выключить WSL";
        shutdown_tip => "wsl --shutdown: stops Linux, Docker and everything running in them", "wsl --shutdown: остановит Linux, Docker и всё, что в них запущено";
        reclaim_tip => "Linux keeps files it has read in memory, just in case, and gives that memory back to Windows slowly.\nThis frees the cache right away. Programs and data are not touched: pending writes go to disk first.\nThe cost: the first file reads afterwards are a bit slower.",
                       "Linux держит прочитанные файлы в памяти про запас и сам отдаёт их Windows медленно.\nКнопка сбрасывает этот кэш сразу. Программы и данные не трогает: всё недописанное сначала уходит на диск.\nЦена — первое чтение файлов после сброса чуть медленнее.";
        auto => "Auto", "Авто";
        auto_on => "Auto cache return is on", "Авто-возврат кэша включён";
        auto_off => "Auto cache return is off", "Авто-возврат кэша выключен";
        dropping => "Freeing cache…", "Сбрасываю кэш…";
        drop_failed => "Could not free the cache", "Не получилось сбросить кэш";
        dropped => "Cache freed", "Кэш сброшен";
        expand_all => "Expand all", "Развернуть всё";
        collapse_all => "Collapse all", "Свернуть всё";
        settings => "Settings", "Настройки";
        no_data => "No data", "Нет данных";
        nothing_found => "Nothing found", "Ничего не нашлось";
        copied => "Copied", "Скопировано";
        col_program => "Program", "Программа";
        col_folder => "Folder", "Папка";
        col_processes => "Processes", "Процессов";
        col_memory => "Memory", "Память";
        col_cpu => "CPU", "ЦП";
        restart => "Restart", "Перезапустить";
        open_project_folder => "Open project folder", "Открыть папку проекта";
        details => "Details", "Подробности";
        hide_details => "Hide details", "Скрыть подробности";
        copy_container_id => "Copy container ID", "Копировать ID контейнера";
        open_in_explorer => "Open folder in Explorer", "Открыть папку в Проводнике";
        show_processes => "Show processes", "Показать процессы";
        hide_processes => "Hide processes", "Свернуть процессы";
        copy_pid => "Copy PID", "Копировать PID";
        copy_command => "Copy command", "Копировать команду";
        copy => "Copy", "Копировать";
        cancel => "Cancel", "Отмена";
        end_ok => "End", "Завершить";
        stop_ok => "Stop", "Остановить";
        shutdown_title => "Shut down WSL completely?", "Выключить WSL целиком?";
        shutdown_body => "Linux, Docker and everything in them will stop: dev servers, databases, agents.\nThe memory goes back to Windows right away. This window will close.",
                         "Остановятся Linux, Docker и всё, что в них запущено: dev-серверы, базы, агенты.\nПамять вернётся Windows сразу. Окно закроется.";
        shutdown_ok => "Shut down", "Выключить";
        shutting_down => "Shutting down WSL…", "Выключаю WSL…";
        restart_body => "The container stops and starts again right away. The service is unavailable while it comes back up.",
                        "Контейнер остановится и сразу запустится заново. Пока он поднимается, сервис будет недоступен.";
        stop_body => "The container gets docker stop: a graceful shutdown first, a forced one after 10 seconds.\nData in volumes is kept; start it again with docker start or Docker Desktop.",
                     "Контейнер получит docker stop: сначала мягкое завершение, через 10 секунд принудительное.\nДанные в томах сохранятся, запустить обратно можно через docker start или Docker Desktop.";
        hotkeys => "Del — end   ·   double-click or → — processes   ·   right-click — menu   ·   F5 — refresh",
                   "Del — завершить   ·   двойной клик или → — процессы   ·   ПКМ — меню   ·   F5 — обновить";
        reconnecting => "WSL is not responding, reconnecting…", "WSL не отвечает, переподключаюсь…";
        set_language => "Language", "Язык";
        set_lang_system => "Same as Windows", "Как в Windows";
        set_auto_title => "Return cache to Windows automatically", "Возвращать кэш Windows автоматически";
        set_auto_note => "Checked every few seconds; the cache is freed at most once every 5 minutes while the app is running.",
                         "Проверка каждые пару секунд, сброс не чаще раза в 5 минут, пока программа запущена.";
        set_threshold => "when the cache is larger than", "когда кэш больше";
        set_autostart => "Start with Windows (minimized)", "Запускать вместе с Windows (свёрнутым)";
        set_autostart_note => "So the cache keeps being returned even if you forget to open the window.",
                              "Чтобы кэш возвращался, даже если забыть открыть окно.";
        set_done => "Done", "Готово";
    }

    // -- strings with values ----------------------------------------------------------------------

    pub fn host_line(self, used: f64, total: f64, pct: f64) -> String {
        self.pick(
            format!("All of Windows: {} of {} ({pct:.0}%)", self.gb_short(used), self.gb(total)),
            format!("Вся Windows: {} из {} ({pct:.0}%)", self.gb_short(used), self.gb(total)),
        )
    }

    pub fn made_of(self, v: f64) -> String {
        self.pick(format!("What makes up {}", self.gb(v)), format!("Из чего сложились {}", self.gb(v)))
    }

    pub fn mem_tooltip(self, limit: f64, free: f64) -> String {
        self.pick(
            format!(
                "Windows sees the whole WSL virtual machine as one process, VmmemWSL.\n\n\
                 Programs — memory of the processes below plus the Linux kernel.\n\
                 Cache — files Linux has read and keeps in memory just in case. It is not a leak, but Windows won't get this memory back until the cache is freed.\n\
                 Not returned — memory Linux has already freed but Windows hasn't taken back yet.\n\n\
                 WSL limit: {}, free inside: {}.",
                self.gb(limit),
                self.gb(free)
            ),
            format!(
                "Windows видит всю виртуальную машину WSL одним процессом VmmemWSL.\n\n\
                 Программы — память процессов из таблицы ниже и ядра Linux.\n\
                 Кэш — файлы, которые Linux прочитал и держит в памяти про запас. Это не утечка, но Windows эту память не получит, пока кэш не сбросят.\n\
                 Не отдано — память, которую Linux уже освободил, а Windows ещё не забрала обратно.\n\n\
                 Лимит WSL: {}, свободно внутри: {}.",
                self.gb(limit),
                self.gb(free)
            ),
        )
    }

    pub fn reclaim_btn(self, cache_mb: f64) -> String {
        let base = match self {
            Lang::En => "Free cache",
            Lang::Ru => "Вернуть кэш",
        };
        if cache_mb >= 300.0 { format!("{base} · {}", self.gb(cache_mb)) } else { base.to_string() }
    }

    pub fn auto_tip(self, threshold_gb: u32) -> String {
        self.pick(
            format!("Free the cache on its own when it grows past {threshold_gb} GB.\nAt most once every 5 minutes, while the app is running."),
            format!("Возвращать кэш самому, когда он больше {threshold_gb} ГБ.\nНе чаще раза в 5 минут, пока программа запущена."),
        )
    }

    pub fn dropped_from(self, before_mb: f64) -> String {
        self.pick(
            format!("Cache freed. VmmemWSL was {}; Windows takes the memory back within half a minute", self.gb(before_mb)),
            format!("Кэш сброшен. Было {}, Windows заберёт освободившееся за полминуты", self.gb(before_mb)),
        )
    }

    pub fn auto_reclaimed(self, cache_mb: f64) -> String {
        self.pick(
            format!("Auto: returned the Linux cache to Windows (was {})", self.gb(cache_mb)),
            format!("Авто: вернул Windows кэш Linux (было {})", self.gb(cache_mb)),
        )
    }

    pub fn spawn_failed(self, err: &str) -> String {
        self.pick(format!("Could not start wsl.exe: {err}"), format!("Не удалось запустить wsl.exe: {err}"))
    }

    pub fn stop_item(self, name: &str) -> String {
        self.pick(format!("Stop “{name}”"), format!("Остановить «{name}»"))
    }

    pub fn end_item(self, name: &str) -> String {
        self.pick(format!("End “{name}”"), format!("Завершить «{name}»"))
    }

    pub fn end_pid(self, pid: i32) -> String {
        self.pick(format!("End PID {pid}"), format!("Завершить PID {pid}"))
    }

    pub fn kill_title(self, what: &str) -> String {
        self.pick(format!("End “{what}”?"), format!("Завершить «{what}»?"))
    }

    pub fn kill_body(self, n: usize, mem_mb: f64) -> String {
        self.pick(
            format!(
                "{}, {} of memory.\nThe program gets a normal termination signal (SIGTERM) and can close itself.",
                self.count(n, Noun::Process),
                self.mb(mem_mb)
            ),
            format!(
                "{}, {} памяти.\nПрограмма получит обычный сигнал завершения (SIGTERM) и сможет закрыться сама.",
                self.count(n, Noun::Process),
                self.mb(mem_mb)
            ),
        )
    }

    pub fn restart_title(self, name: &str) -> String {
        self.pick(format!("Restart “{name}”?"), format!("Перезапустить «{name}»?"))
    }

    pub fn stop_title(self, name: &str) -> String {
        self.pick(format!("Stop “{name}”?"), format!("Остановить «{name}»?"))
    }

    pub fn ending(self, what: &str) -> String {
        self.pick(format!("Ending “{what}”…"), format!("Завершаю «{what}»…"))
    }

    pub fn ended(self, what: &str) -> String {
        self.pick(format!("“{what}” got the termination signal"), format!("«{what}» получил сигнал завершения"))
    }

    pub fn end_failed(self, what: &str) -> String {
        self.pick(format!("Could not end “{what}”"), format!("Не удалось завершить «{what}»"))
    }

    pub fn docker_progress(self, name: &str, restart: bool) -> String {
        match (self, restart) {
            (Lang::En, true) => format!("Restarting “{name}”…"),
            (Lang::En, false) => format!("Stopping “{name}”…"),
            (Lang::Ru, true) => format!("Перезапускаю «{name}»…"),
            (Lang::Ru, false) => format!("Останавливаю «{name}»…"),
        }
    }

    pub fn docker_done(self, name: &str, restart: bool, ok: bool) -> String {
        match (self, ok, restart) {
            (Lang::En, true, true) => format!("“{name}” restarted"),
            (Lang::En, true, false) => format!("“{name}” stopped"),
            (Lang::En, false, _) => format!("Docker could not {} “{name}”", if restart { "restart" } else { "stop" }),
            (Lang::Ru, true, true) => format!("«{name}» перезапущен"),
            (Lang::Ru, true, false) => format!("«{name}» остановлен"),
            (Lang::Ru, false, _) => format!("Docker не смог {} «{name}»", if restart { "перезапустить" } else { "остановить" }),
        }
    }

    pub fn status_line(self, time: &str, procs: usize, groups: usize, containers: usize) -> String {
        let mut s = match self {
            Lang::En => format!("Updated {time} · {} in {}", self.count(procs, Noun::Process), self.count(groups, Noun::Group)),
            Lang::Ru => format!("Обновлено {time} · {} в {}", self.count(procs, Noun::Process), self.count(groups, Noun::Group)),
        };
        if containers > 0 {
            s += &match self {
                Lang::En => format!(" · {} Docker {}", containers, if containers == 1 { "container" } else { "containers" }),
                Lang::Ru => format!(" · {} Docker", self.count(containers, Noun::Container)),
            };
        }
        s
    }

    pub fn threshold_value(self, gb: u32) -> String {
        self.pick(format!("{gb} GB"), format!("{gb} ГБ"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_follow_the_language() {
        assert_eq!(Lang::En.mb(1943.4), "1,943\u{00A0}MB");
        assert_eq!(Lang::Ru.mb(1943.4), "1\u{00A0}943\u{00A0}МБ");
        assert_eq!(Lang::En.gb(8806.4), "8.6\u{00A0}GB");
        assert_eq!(Lang::Ru.gb(8806.4), "8,6\u{00A0}ГБ");
        assert_eq!(Lang::En.pct(7.44), "7.4%");
        assert_eq!(Lang::Ru.pct(7.44), "7,4%");
    }

    #[test]
    fn plurals() {
        assert_eq!(Lang::En.count(1, Noun::Process), "1 process");
        assert_eq!(Lang::En.count(5, Noun::Process), "5 processes");
        assert_eq!(Lang::Ru.count(1, Noun::Process), "1 процесс");
        assert_eq!(Lang::Ru.count(3, Noun::Process), "3 процесса");
        assert_eq!(Lang::Ru.count(11, Noun::Process), "11 процессов");
        assert_eq!(Lang::Ru.count(21, Noun::Container), "21 контейнер");
    }

    #[test]
    fn pref_roundtrip() {
        for p in [LangPref::System, LangPref::En, LangPref::Ru] {
            assert_eq!(LangPref::from_key(p.key()), p);
        }
    }
}

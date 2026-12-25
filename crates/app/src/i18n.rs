//! Texts in both languages.

use dir_sync_core::fsutil::PairProblem;
use dir_sync_core::jobs::{JobKind, SkipReason};
use dir_sync_core::model::{Block, Side};
use dir_sync_core::plan::Label;
use dir_sync_core::store::State;
use dir_sync_core::sync::Pause;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Lang {
    Ru,
    #[default]
    En,
}

impl Lang {
    /// Picks a language for a locale such as `ru-RU`.
    pub fn for_locale(locale: &str) -> Self {
        if locale.to_lowercase().starts_with("ru") {
            Lang::Ru
        } else {
            Lang::En
        }
    }

    pub fn pick<T>(self, ru: T, en: T) -> T {
        match self {
            Lang::Ru => ru,
            Lang::En => en,
        }
    }
}

macro_rules! texts {
    ($($name:ident: $ru:literal, $en:literal;)*) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum Text { $($name),* }

        impl Text {
            #[cfg(test)]
            const ALL: &[Text] = &[$(Text::$name),*];
        }

        impl Lang {
            pub fn t(self, text: Text) -> &'static str {
                match text { $(Text::$name => self.pick($ru, $en)),* }
            }
        }
    };
}

texts! {
    Sessions: "Сессии", "Sessions";
    NewComparison: "Новое сравнение", "New comparison";
    NoSessions: "Здесь появится история сравнений.", "Your comparisons will appear here.";
    NoSessionsHint: "Выберите две папки, и программа покажет, чем они отличаются.", "Pick two folders to see how they differ.";
    Open: "Открыть", "Open";
    Repeat: "Повторить", "Repeat";
    RepeatHint: "Сравнить те же папки заново и перенести отметки", "Compare the same folders again and keep the ticks";
    Delete: "Удалить", "Delete";
    DeleteQuestion: "Удалить сессию?", "Delete this session?";
    DeleteHint: "Исчезнут только данные программы. Ваши файлы останутся на месте.", "Only the program's own data goes away. Your files stay where they are.";
    Cancel: "Отмена", "Cancel";
    Damaged: "Файл сессии повреждён", "The session file is damaged";

    StepFolders: "Папки", "Folders";
    StepCompare: "Сравнение", "Comparison";
    StepChoose: "Выбор", "Selection";
    StepReview: "Проверка", "Review";
    StepCopy: "Копирование", "Copying";

    LeftFolder: "Левая папка", "Left folder";
    RightFolder: "Правая папка", "Right folder";
    Browse: "Выбрать…", "Browse…";
    PathHint: "Вставьте путь или нажмите «Выбрать»", "Paste a path or press Browse";
    HowToCompare: "Когда читать файлы с одинаковым путём и размером", "When to read files with the same path and size";
    ModeNormal: "Читать, если даты изменения разные", "Read if the modification dates differ";
    ModeNormalHint: "Подходит почти всегда.", "Fits almost every case.";
    ModeQuick: "Не читать", "Do not read";
    ModeQuickHint: "Быстрее всего, но изменения без смены размера останутся незамеченными.", "The fastest way, but changes that keep the size go unnoticed.";
    ModeFull: "Читать все", "Read all";
    ModeFullHint: "Точнее всего. Программа прочитает обе папки целиком.", "The most exact way. Both folders are read in full.";
    Excludes: "Не сравнивать", "Leave out";
    ExcludesHint: "По одному имени в строке. Знак * заменяет любые символы.", "One name per line. An asterisk stands for any characters.";
    ResetExcludes: "Вернуть исходный список", "Restore the original list";
    Compare: "Сравнить", "Compare";

    Walking: "Собираю список файлов", "Listing files";
    Reading: "Сравниваю содержимое", "Comparing contents";
    Loading: "Открываю сессию", "Opening the session";
    Stop: "Остановить", "Stop";
    Interrupted: "Сравнение прервалось. Посчитанные хэши сохранены, поэтому повтор пройдёт быстрее.", "The comparison was interrupted. Finished hashes are kept, so another try will be faster.";
    CompareAgain: "Сравнить снова", "Compare again";

    OnlyLeft: "Только слева", "Only left";
    OnlyRight: "Только справа", "Only right";
    Here: "Только здесь", "Only here";
    Missing: "Нет здесь", "Missing here";
    Changed: "Изменён", "Changed";
    Partial: "Не полностью", "Cut off";
    Renamed: "Другое имя", "Other name";
    Same: "Одинаковые", "Same";
    Split: "Разделить панели", "Split panels";
    Join: "Связать панели", "Link panels";
    ExpandAll: "Развернуть все", "Expand all";
    CollapseAll: "Свернуть все", "Collapse all";
    MissingRight: "Недостающее направо", "Missing to the right";
    MissingLeft: "Недостающее налево", "Missing to the left";
    MissingHint: "Отметить всё, чего нет на другой стороне или что скопировано туда не полностью", "Tick everything the other side lacks or has only in part";
    Newer: "Новые из изменённых", "Newer of the changed";
    NewerHint: "Из двух разных версий взять ту, что изменена позже. Для недокопированных файлов взять полную.", "Take the later version of each changed file, and the complete one of each cut-off file";
    ClearAll: "Снять отметки", "Clear ticks";
    Undo: "Отменить", "Undo";
    Redo: "Вернуть", "Redo";
    NotHere: "нет здесь", "not here";
    CopiedNow: "готово", "done";
    NothingToShow: "Под этот фильтр ничего не подходит.", "Nothing matches this filter.";
    Identical: "Папки одинаковые.", "The folders are identical.";
    ToReview: "Проверить план", "Review the plan";
    NothingTicked: "Отметьте файлы, которые нужно скопировать.", "Tick the files you want to copy.";
    ToRight: "Направо", "To the right";
    ToLeft: "Налево", "To the left";
    Issues: "Не удалось прочитать", "Could not be read";
    FolderGone: "Папка недоступна. Подключите диск или укажите новый путь.", "The folder is not available. Connect the disk or pick another path.";
    PickOther: "Указать путь", "Pick a path";

    FreeSpace: "Свободно", "Free";
    NotEnoughSpace: "Места не хватит", "Not enough space";
    KeepOld: "Сохранять прежние версии", "Keep replaced files";
    KeepOldHint: "Заменённые файлы переедут в папку .dir_sync_old внутри той же папки.", "Replaced files move to .dir_sync_old inside the same folder.";
    CheckCopies: "Проверять хэш каждой копии", "Check the hash of every copy";
    CheckCopiesHint: "Программа прочитает каждую копию ещё раз. Это заметно дольше.", "Every copy is read back. This takes noticeably longer.";
    Back: "Назад", "Back";
    Start: "Начать копирование", "Start copying";
    Continue: "Продолжить", "Continue";
    Pause: "Пауза", "Pause";
    Copying: "Копирую", "Copying";
    Pausing: "Останавливаюсь", "Stopping";
    Paused: "Пауза", "Paused";
    Finished: "Готово", "Finished";
    RetrySkipped: "Повторить пропущенные", "Try skipped files again";
    ChangePlan: "Изменить план", "Change the plan";
    OnlySkipped: "Только пропущенные", "Only skipped";
    CrashNote: "Копирование оборвалось. Когда продолжите, программа проверит последние копии.", "The copying was cut off. The latest copies will be checked when you continue.";
    DiskIsHere: "Диск подключён, продолжить", "The disk is connected, continue";
    Waiting: "ждёт", "waiting";
    Language: "Язык", "Language";
    SystemLanguage: "Как в системе", "Same as the system";
    Close: "Закрыть", "Close";
}

/// Russian needs three forms: 1 файл, 2 файла, 5 файлов.
fn plural_ru(n: u64, one: &'static str, few: &'static str, many: &'static str) -> &'static str {
    match (n % 10, n % 100) {
        (_, 11..=14) => many,
        (1, _) => one,
        (2..=4, _) => few,
        _ => many,
    }
}

impl Lang {
    pub fn files(self, n: u64) -> String {
        let word = self.pick(
            plural_ru(n, "файл", "файла", "файлов"),
            if n == 1 { "file" } else { "files" },
        );
        format!("{} {word}", self.number(n))
    }

    pub fn renames(self, n: u64) -> String {
        let word = self.pick(
            plural_ru(n, "переименование", "переименования", "переименований"),
            if n == 1 { "rename" } else { "renames" },
        );
        format!("{} {word}", self.number(n))
    }

    pub fn skipped(self, n: u64) -> String {
        self.pick(
            format!("Пропущено: {}", self.number(n)),
            format!("Skipped: {}", self.number(n)),
        )
    }

    pub fn found(self, n: u64) -> String {
        self.pick(
            format!("Найдено: {}", self.number(n)),
            format!("Found: {}", self.number(n)),
        )
    }

    pub fn left_to_go(self, time: &str) -> String {
        self.pick(format!("осталось {time}"), format!("{time} left"))
    }

    pub fn also_known_as(self, path: &str) -> String {
        self.pick(format!("здесь: {path}"), format!("here: {path}"))
    }

    pub fn state(self, state: State) -> &'static str {
        match state {
            State::Comparing => self.pick("сравнение не закончено", "comparison not finished"),
            State::Choosing => self.pick("выбор файлов", "choosing files"),
            State::Running => self.pick("копирование прервалось", "copying was cut off"),
            State::Paused => self.pick("на паузе", "paused"),
            State::Finished => self.pick("завершена", "finished"),
        }
    }

    pub fn label(self, label: Label) -> &'static str {
        match label {
            Label::Tick => self.pick("отметку", "tick"),
            Label::Untick => self.pick("снятие отметки", "untick"),
            Label::Missing(Side::Left) => {
                self.pick("«Недостающее направо»", "“Missing to the right”")
            }
            Label::Missing(Side::Right) => {
                self.pick("«Недостающее налево»", "“Missing to the left”")
            }
            Label::Newer => self.pick("«Новые из изменённых»", "“Newer of the changed”"),
            Label::Clear => self.pick("«Снять отметки»", "“Clear ticks”"),
            Label::Inherited => self.pick("перенос прошлых отметок", "ticks from the last time"),
        }
    }

    pub fn block(self, block: Block) -> &'static str {
        match block {
            Block::Symlink => self.pick("ссылка, не копируется", "link, not copied"),
            Block::Special => self.pick("особый файл, не копируется", "special file, not copied"),
            Block::TypeConflict => self.pick(
                "с одной стороны файл, с другой папка",
                "a file on one side, a folder on the other",
            ),
            Block::Unreadable => self.pick("не читается", "cannot be read"),
            Block::BadName => self.pick("недопустимое имя", "name not allowed"),
        }
    }

    pub fn job(self, kind: JobKind) -> &'static str {
        match kind {
            JobKind::Copy => self.pick("скопировать", "copy"),
            JobKind::Replace => self.pick("заменить", "replace"),
            JobKind::Rename => self.pick("переименовать", "rename"),
            JobKind::MakeDir => self.pick("создать папку", "create folder"),
        }
    }

    pub fn skip_reason(self, reason: &SkipReason) -> String {
        let text = match reason {
            SkipReason::SourceGone => self.pick("исходный файл исчез", "the source is gone"),
            SkipReason::SourceChanged => self.pick(
                "исходный файл изменился после сравнения",
                "the source has changed since the comparison",
            ),
            SkipReason::TargetChanged => self.pick(
                "заменяемый файл изменился после сравнения",
                "the file to replace has changed since the comparison",
            ),
            SkipReason::TargetExists => {
                self.pick("это имя уже занято", "the name is already taken")
            }
            SkipReason::NoPermission => self.pick("нет прав доступа", "permission denied"),
            SkipReason::CheckFailed => self.pick(
                "копия не совпала с исходным файлом",
                "the copy does not match the source",
            ),
            SkipReason::Io(message) => message,
        };
        text.to_owned()
    }

    pub fn pause(self, pause: &Pause) -> String {
        let side = |s: Side| match s {
            Side::Left => self.pick("левой", "left"),
            Side::Right => self.pick("правой", "right"),
        };
        match pause {
            Pause::User => self.t(Text::Paused).to_owned(),
            Pause::RootGone(s) => self.pick(
                format!(
                    "Нет доступа к {} папке. Подключите диск и продолжите.",
                    side(*s)
                ),
                format!(
                    "The {} folder is gone. Connect the disk and continue.",
                    side(*s)
                ),
            ),
            Pause::RootEmpty(s) => self.pick(
                format!(
                    "В {} папке нет ни одного знакомого файла. Проверьте, подключён ли диск.",
                    side(*s)
                ),
                format!(
                    "The {} folder has none of the known files. Check that the disk is connected.",
                    side(*s)
                ),
            ),
            Pause::DiskFull(s) => self.pick(
                format!(
                    "Кончилось место в {} папке. Освободите его и продолжите.",
                    side(*s)
                ),
                format!(
                    "The {} folder is out of space. Free some and continue.",
                    side(*s)
                ),
            ),
            Pause::WriteFailed(s, message) => self.pick(
                format!(
                    "Диск с {} папкой не смог сохранить данные: {message}. Когда продолжите, программа проверит последние копии.",
                    side(*s)
                ),
                format!(
                    "The disk of the {} folder could not keep the data: {message}. The latest copies will be checked when you continue.",
                    side(*s)
                ),
            ),
            Pause::Store(message) => self.pick(
                format!("Не удалось записать ход работы: {message}"),
                format!("Could not save the progress: {message}"),
            ),
        }
    }

    pub fn pair_problem(self, problem: PairProblem) -> &'static str {
        match problem {
            PairProblem::Unavailable(Side::Left) => self.pick(
                "Левая папка не открывается.",
                "The left folder cannot be opened.",
            ),
            PairProblem::Unavailable(Side::Right) => self.pick(
                "Правая папка не открывается.",
                "The right folder cannot be opened.",
            ),
            PairProblem::SameFolder => {
                self.pick("Это одна и та же папка.", "This is the same folder twice.")
            }
            PairProblem::Nested(Side::Left) => self.pick(
                "Левая папка лежит внутри правой.",
                "The left folder is inside the right one.",
            ),
            PairProblem::Nested(Side::Right) => self.pick(
                "Правая папка лежит внутри левой.",
                "The right folder is inside the left one.",
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locales() {
        assert_eq!(Lang::for_locale("ru-RU"), Lang::Ru);
        assert_eq!(Lang::for_locale("RU"), Lang::Ru);
        assert_eq!(Lang::for_locale("de-DE"), Lang::En);
    }

    #[test]
    fn every_text_has_both_languages() {
        let cyrillic = |s: &str| s.chars().any(|c| ('а'..='я').contains(&c));
        for text in Text::ALL {
            assert!(cyrillic(Lang::Ru.t(*text)), "{text:?}");
            assert!(!cyrillic(Lang::En.t(*text)), "{text:?}");
        }
    }

    #[test]
    fn russian_plurals() {
        let cases = [
            (1, "файл"),
            (2, "файла"),
            (5, "файлов"),
            (11, "файлов"),
            (21, "файл"),
        ];
        for (n, word) in cases {
            assert_eq!(Lang::Ru.files(n), format!("{n} {word}"));
        }
        assert_eq!(Lang::Ru.renames(3), "3 переименования");
        assert_eq!(Lang::En.files(1), "1 file");
        assert_eq!(Lang::En.files(2), "2 files");
        assert_eq!(Lang::En.renames(1), "1 rename");
        assert_eq!(Lang::En.renames(0), "0 renames");
    }

    #[test]
    fn every_state_is_described() {
        for lang in [Lang::Ru, Lang::En] {
            let mut seen = std::collections::HashSet::new();
            let mut add = |s: String| assert!(!s.is_empty() && seen.insert(s.clone()), "{s}");
            for s in [
                State::Comparing,
                State::Choosing,
                State::Running,
                State::Paused,
                State::Finished,
            ] {
                add(lang.state(s).into());
            }
            for l in [
                Label::Tick,
                Label::Untick,
                Label::Missing(Side::Left),
                Label::Missing(Side::Right),
                Label::Newer,
                Label::Clear,
                Label::Inherited,
            ] {
                add(lang.label(l).into());
            }
            for b in [
                Block::Symlink,
                Block::Special,
                Block::TypeConflict,
                Block::Unreadable,
                Block::BadName,
            ] {
                add(lang.block(b).into());
            }
            for k in [
                JobKind::Copy,
                JobKind::Replace,
                JobKind::Rename,
                JobKind::MakeDir,
            ] {
                add(lang.job(k).into());
            }
            for r in [
                SkipReason::SourceGone,
                SkipReason::SourceChanged,
                SkipReason::TargetChanged,
                SkipReason::TargetExists,
                SkipReason::NoPermission,
                SkipReason::CheckFailed,
                SkipReason::Io("bad sector".into()),
            ] {
                add(lang.skip_reason(&r));
            }
            for p in [
                Pause::User,
                Pause::RootGone(Side::Left),
                Pause::RootGone(Side::Right),
                Pause::RootEmpty(Side::Left),
                Pause::DiskFull(Side::Left),
                Pause::WriteFailed(Side::Right, "broken".into()),
                Pause::Store("locked".into()),
            ] {
                add(lang.pause(&p));
            }
            for p in [
                PairProblem::Unavailable(Side::Left),
                PairProblem::Unavailable(Side::Right),
                PairProblem::SameFolder,
                PairProblem::Nested(Side::Left),
                PairProblem::Nested(Side::Right),
            ] {
                add(lang.pair_problem(p).into());
            }
            add(lang.skipped(1));
            add(lang.found(1));
            add(lang.left_to_go("1"));
            add(lang.also_known_as("a"));
        }
    }
}

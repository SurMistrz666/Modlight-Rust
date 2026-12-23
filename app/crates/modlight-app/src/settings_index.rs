//! Not upstream: every single setting by the page it is on, for the searches: the one through the
//! whole app (`finder.rs`) and the settings window's own.
//!
//! The pages are code and are drawn with an account, devices and files at hand, so they cannot
//! be asked what is on them. It is written down here instead, and a test draws every page and
//! compares: a setting that is missing here, or gone from its page, fails it.

#[cfg(not(windows))]
use modlight_core::l10n::mac;
use modlight_core::l10n::{Key, port, s, t};

use crate::app_pages::{DONT_SHOW_PRINT_DIALOG, TASKBAR_PROGRESS};
use crate::task_pages::HIDE_TASKBAR;

/// A card of a page, or the rows above its first card.
pub struct Part {
    pub title: Option<Key>,
    pub rows: &'static [Key],
}

/// A setting of a page, or a whole card of it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Setting {
    pub key: Key,
    /// The card it is on, unless it is that card.
    pub part: Option<Key>,
}

/// The settings of a page, from its top to its bottom.
pub fn of(section: &str) -> impl Iterator<Item = Setting> + use<> {
    let parts = SETTINGS
        .iter()
        .find(|(id, _)| *id == section)
        .map_or(&[][..], |(_, parts)| parts);
    parts.iter().flat_map(|part| {
        let title = part.title.map(|key| Setting { key, part: None });
        title.into_iter().chain(part.rows.iter().map(|key| Setting {
            key: *key,
            part: part.title,
        }))
    })
}

/// What a setting is called in a list, where no field follows its colon.
pub fn name(key: Key) -> &'static str {
    bare(t(key))
}

/// The words without the colon at their end.
pub fn bare(words: &str) -> &str {
    words.trim().trim_end_matches(':')
}

/// Polish words somebody may look for a page by, beside its name: upstream's search words
/// (`Section::aliases`) are English.
pub fn polish_words(section: &str) -> &'static str {
    match section {
        "account.profile" => "konto profil avatar hasło synchronizacja wylogowanie",
        "account.links" => "linki adresy domena tag prywatność skracanie",
        "account.storage" => "miejsce dysk limit folder domyślny",
        "task.capture-region" => "obszar zaznaczanie wycinek lupa celownik",
        "task.capture" => "zrzut ekranu okno kursor opóźnienie cień",
        "task.image" => "format jakość obraz zdjęcie zamazywanie cenzura hasła",
        "task.image-effects" => "efekty znak wodny filtry",
        "task.image-thumbnail" => "miniatury podgląd",
        "task.upload-file-naming" => "nazwy plików wzorzec numerowanie",
        "task.capture-screen-recorder" => "nagrywanie wideo film klatki mikrofon dźwięk",
        "task.capture-ocr" => "tekst ze zdjęcia odczytywanie rozpoznawanie",
        "application.clipboard-formats" => "formaty kopiowania markdown bbcode html schowek",
        "task.upload-clipboard" => "schowek wklejanie",
        "application.upload" => "wysyłanie wgrywanie limity ponawianie",
        "application.history" => "historia ostatnie zadania tekst na zrzutach",
        "hotkeys.list" => "skróty klawiszowe klawiatura klawisze",
        "task.general-notifications" => "dźwięki powiadomienia dymek",
        "task.tools" => "narzędzia pipeta kolor",
        "task.actions" => "akcje programy zewnętrzne",
        "task.watch-folders" => "obserwowane foldery automatyczne wysyłanie",
        "application.theme" => "motyw skórka wygląd ciemny jasny kolor akcentu",
        "application.general" => "język zasobnik pasek menu ikona aktualizacje",
        "application.integration" => "autostart uruchamianie logowanie menu kontekstowe usługi",
        "application.components" => "składniki komponenty programy pobieranie",
        "application.paths" => "ścieżki katalog folder zrzutów",
        "application.settings" => "kopia zapasowa eksport import przywracanie ustawień",
        "application.print" => "drukowanie drukarka",
        "application.proxy" => "pośrednik sieć",
        "application.advanced" | "task.advanced" => "zaawansowane wszystkie",
        _ => "",
    }
}

#[rustfmt::skip]
static SETTINGS: &[(&str, &[Part])] = &[
    (
        "account.profile",
        &[
            Part {
                title: Some(s::SettingsWindow_AccountStorageUsed),
                rows: &[],
            },
            Part {
                title: Some(port::SettingsSyncTitle),
                rows: &[],
            },
            Part {
                title: Some(s::SettingsWindow_AccountSecurity),
                rows: &[],
            },
        ],
    ),
    (
        "account.links",
        &[
            Part {
                title: Some(s::SettingsWindow_AccountLinkShape),
                rows: &[],
            },
            Part {
                title: Some(s::SettingsWindow_AccountPrivacy),
                rows: &[],
            },
            Part {
                title: Some(s::SettingsWindow_AccountNaming),
                rows: &[],
            },
            Part {
                title: Some(s::SettingsWindow_AccountFilePassword),
                rows: &[],
            },
        ],
    ),
    (
        "account.storage",
        &[
            Part {
                title: Some(s::SettingsWindow_AccountDefaultFolder),
                rows: &[],
            },
        ],
    ),
    (
        "task.capture-region",
        &[
            Part {
                title: Some(s::TaskSettingsWindow_Selection),
                rows: &[s::TaskSettingsWindow_UseMultiRegionMode, s::TaskSettingsWindow_DetectWindowRegions, #[cfg(windows)] s::TaskSettingsWindow_AlsoDetectControlsInsideWindows, s::TaskSettingsWindow_RestrictCaptureAndCursorToTheActiveMonitor, s::TaskSettingsWindow_BackgroundDimStrengthPercent],
            },
            Part {
                title: Some(s::TaskSettingsWindow_MouseActions),
                rows: &[s::TaskSettingsWindow_RightClick, s::TaskSettingsWindow_MiddleClick, s::TaskSettingsWindow_Mouse4Click, s::TaskSettingsWindow_Mouse5Click],
            },
            Part {
                title: Some(s::TaskSettingsWindow_InformationAndMagnifier),
                rows: &[s::TaskSettingsWindow_ShowPositionAndSizeInfo, s::TaskSettingsWindow_UseCustomInfoText, s::TaskSettingsWindow_ShowMagnifierNearCursor, s::TaskSettingsWindow_UseSquareMagnifier, s::TaskSettingsWindow_MagnifierPixelCount, s::TaskSettingsWindow_MagnifierPixelSize, s::TaskSettingsWindow_ShowCenterCrosshair, s::TaskSettingsWindow_ShowScreenWideCrosshair],
            },
            Part {
                title: Some(s::TaskSettingsWindow_FixedSizeAndPerformance),
                rows: &[s::TaskSettingsWindow_FixedSizeRegionMode, s::TaskSettingsWindow_FixedWidth, s::TaskSettingsWindow_FixedHeight, s::TaskSettingsWindow_ShowFPS],
            },
            Part {
                title: Some(s::TaskSettingsWindow_SnapSizes),
                rows: &[],
            },
        ],
    ),
    (
        "task.capture",
        &[
            Part {
                title: Some(s::TaskSettingsWindow_Screenshots),
                rows: &[s::TaskSettingsWindow_ShowCursorInScreenshots, s::TaskSettingsWindow_ScreenshotDelaySeconds, s::TaskSettingsWindow_CaptureWindowWithTransparency, s::TaskSettingsWindow_CaptureWindowWithShadow, #[cfg(windows)] s::TaskSettingsWindow_ShadowOffset, #[cfg(windows)] s::TaskSettingsWindow_CaptureClientAreaForWindowCaptures, HIDE_TASKBAR, s::TaskSettingsWindow_AutomaticallyHideDesktopIcons],
            },
            Part {
                title: Some(s::TaskSettingsWindow_PreconfiguredRegion),
                rows: &[],
            },
            Part {
                title: Some(s::TaskSettingsWindow_PreconfiguredWindow),
                rows: &[s::TaskSettingsWindow_WindowTitle],
            },
        ],
    ),
    (
        "task.image",
        &[
            Part {
                title: Some(port::PrivateDataTitle),
                rows: &[port::CoverCaptures],
            },
            Part {
                title: Some(s::TaskSettingsWindow_ImageQuality),
                rows: &[s::TaskSettingsWindow_ImageFormat, s::TaskSettingsWindow_PNGBitDepth, s::TaskSettingsWindow_JPEGQuality, s::TaskSettingsWindow_GIFQuality, s::TaskSettingsWindow_IfFileExists],
            },
            Part {
                title: Some(s::TaskSettingsWindow_AutomaticJPEG),
                rows: &[s::TaskSettingsWindow_UseJPEGIfImageSizeIsBiggerThanTheSpecifiedSize, s::TaskSettingsWindow_SizeLimitKB, s::TaskSettingsWindow_AdjustJPEGQualityAutomaticallyToKeepImageSizeNearTheSpecifiedSize],
            },
        ],
    ),
    (
        "task.image-effects",
        &[
            Part {
                title: Some(s::TaskSettingsWindow_ImageEffects),
                rows: &[s::TaskSettingsWindow_ShowImageEffectsWindowAfterCapture, s::TaskSettingsWindow_OnlyApplyEffectsToRegionCapture, s::TaskSettingsWindow_UseRandomImageEffect],
            },
        ],
    ),
    (
        "task.image-thumbnail",
        &[
            Part {
                title: Some(s::TaskSettingsWindow_Thumbnail),
                rows: &[s::TaskSettingsWindow_Width, s::TaskSettingsWindow_Height, s::TaskSettingsWindow_ThumbnailName, s::TaskSettingsWindow_CreateThumbnailOnlyIfImageIsBiggerThanThumbnailSize],
            },
        ],
    ),
    (
        "task.upload-file-naming",
        &[
            Part {
                title: Some(s::TaskSettingsWindow_NamePatterns),
                rows: &[s::TaskSettingsWindow_CaptureOrClipboardUpload, s::TaskSettingsWindow_WindowCapture, s::TaskSettingsWindow_UseNamePatternForFileUploads, s::TaskSettingsWindow_ReplaceURLProblematicCharactersWithUnderscores, s::TaskSettingsWindow_AutoIncrementNumber],
            },
            Part {
                title: Some(s::TaskSettingsWindow_TimeZone),
                rows: &[s::TaskSettingsWindow_UseCustomTimeZone],
            },
            Part {
                title: Some(s::TaskSettingsWindow_URLReplacement),
                rows: &[s::TaskSettingsWindow_ReplaceResultURLUsingARegularExpression, s::TaskSettingsWindow_Pattern, s::TaskSettingsWindow_Replacement],
            },
        ],
    ),
    (
        "task.capture-screen-recorder",
        &[
            Part {
                title: Some(s::TaskSettingsWindow_Recording),
                rows: &[s::TaskSettingsWindow_ScreenRecordingFPS, s::TaskSettingsWindow_GIFFPS, s::TaskSettingsWindow_ShowCursorInRecording, s::TaskSettingsWindow_ShowRecordingTimer, s::TaskSettingsWindow_ShowRecordingButtonLabels, s::TaskSettingsWindow_StartRecordingAfterADelay, s::TaskSettingsWindow_StartDelaySeconds, s::TaskSettingsWindow_UseFixedDuration, s::TaskSettingsWindow_DurationSeconds],
            },
            Part {
                title: Some(s::TaskSettingsWindow_EncodingAndCapture),
                rows: &[s::TaskSettingsWindow_RecordLosslesslyFirstThenApplyEncodingOptions, s::TaskSettingsWindow_AskForConfirmationWhenAborting, s::TaskSettingsWindow_UseTransparentRegionSelection],
            },
        ],
    ),
    (
        "task.capture-ocr",
        &[
            Part {
                title: Some(s::TaskSettingsWindow_OpticalCharacterRecognition),
                rows: &[s::TaskSettingsWindow_DefaultLanguage, s::TaskSettingsWindow_ProcessOCRSilently, s::TaskSettingsWindow_AutomaticallyCopyResultsToClipboard, s::TaskSettingsWindow_CloseOCRWindowAfterOpeningServiceLink],
            },
        ],
    ),
    (
        "task.upload-clipboard",
        &[
            Part {
                title: Some(s::TaskSettingsWindow_ClipboardContent),
                rows: &[s::TaskSettingsWindow_IfClipboardContainsAFileURLDownloadAndUploadIt, s::TaskSettingsWindow_IfClipboardContainsAURLUseURLShortener, s::TaskSettingsWindow_IfClipboardContainsAURLShareItUsingURLSharingService, s::TaskSettingsWindow_IfClipboardContainsAFolderPathIndexAndUploadIt],
            },
        ],
    ),
    (
        "application.upload",
        &[
            Part {
                title: None,
                rows: &[s::ApplicationSettingsWindow_SimultaneousUploadLimitLabel, s::ApplicationSettingsWindow_BufferSizeLabel, s::ApplicationSettingsWindow_NumberOfTimesToRetryIfUploadFailsLabel],
            },
            Part {
                title: Some(port::StripMetadataTitle),
                rows: &[port::StripMetadataSwitch],
            },
        ],
    ),
    (
        "application.custom-uploaders",
        &[
            Part {
                title: None,
                rows: &[port::CustomUploaderPageEnable],
            },
        ],
    ),
    (
        "application.history",
        &[
            Part {
                title: Some(s::ApplicationSettingsWindow_History),
                rows: &[s::ApplicationSettingsWindow_SaveTasksToHistory, s::ApplicationSettingsWindow_OnlySaveIfUrlIsNotEmpty, port::HistoryReadPictures],
            },
            Part {
                title: Some(s::ApplicationSettingsWindow_RecentTasks),
                rows: &[s::ApplicationSettingsWindow_SaveRecentTasks, s::ApplicationSettingsWindow_MaximumNumberOfTasksToSaveLabel, s::ApplicationSettingsWindow_ShowRecentTasksInMainWindowOnStartup, s::ApplicationSettingsWindow_ShowRecentTasksInTrayMenu, s::ApplicationSettingsWindow_InTrayMenuShowMostRecentTasksFirst],
            },
        ],
    ),
    (
        "task.general-notifications",
        &[
            Part {
                title: Some(s::TaskSettingsWindow_Sounds),
                rows: &[s::TaskSettingsWindow_PlaySoundAfterCaptureIsMade, s::TaskSettingsWindow_PlaySoundAfterTaskIsCompleted, s::TaskSettingsWindow_PlaySoundAfterActionIsCompleted],
            },
            Part {
                title: Some(s::TaskSettingsWindow_ToastNotification),
                rows: &[s::TaskSettingsWindow_ShowToastNotificationAfterTaskIsCompleted, s::TaskSettingsWindow_DurationSeconds, s::TaskSettingsWindow_FadeDurationSeconds, s::TaskSettingsWindow_Placement, s::TaskSettingsWindow_Width, s::TaskSettingsWindow_Height, s::TaskSettingsWindow_LeftClickAction, s::TaskSettingsWindow_RightClickAction, s::TaskSettingsWindow_MiddleClickAction, s::TaskSettingsWindow_NotificationButtonSize, s::TaskSettingsWindow_NotificationButtonsLabel, s::TaskSettingsWindow_AutomaticallyHideOnScreenCapture, s::TaskSettingsWindow_DisableToastNotificationsOnFullscreen],
            },
            Part {
                title: Some(s::TaskSettingsWindow_CustomSounds),
                rows: &[s::TaskSettingsWindow_UseCustomCaptureSound, s::TaskSettingsWindow_UseCustomTaskCompletedSound, s::TaskSettingsWindow_UseCustomActionCompletedSound, s::TaskSettingsWindow_UseCustomErrorSound],
            },
        ],
    ),
    (
        "task.tools",
        &[
            Part {
                title: Some(s::TaskSettingsWindow_ScreenColorPicker),
                rows: &[s::ApplicationSettingsWindow_Format, s::TaskSettingsWindow_FormatCtrlPlusClick, s::TaskSettingsWindow_InfoText, s::TaskSettingsWindow_ShowMagnifier],
            },
        ],
    ),
    (
        "task.actions",
        &[
            Part {
                title: Some(s::TaskSettingsWindow_Actions),
                rows: &[],
            },
        ],
    ),
    (
        "task.watch-folders",
        &[
            Part {
                title: Some(s::TaskSettingsWindow_WatchFolders),
                rows: &[s::TaskSettingsWindow_WatchFoldersAndUploadNewlyCreatedFiles],
            },
        ],
    ),
    (
        "application.theme",
        &[
            Part {
                title: Some(s::ApplicationSettingsWindow_ApplicationTheme),
                rows: &[s::ApplicationSettingsWindow_FollowSystemTheme, s::ApplicationSettingsWindow_ThemeLabel],
            },
            Part {
                title: Some(s::ApplicationSettingsWindow_Skin),
                rows: &[],
            },
            Part {
                title: Some(s::ApplicationSettingsWindow_AccentColor),
                rows: &[s::ApplicationSettingsWindow_FollowSystemAccentColor],
            },
        ],
    ),
    (
        "application.general",
        &[
            Part {
                title: Some(s::ApplicationSettingsWindow_Application),
                rows: &[s::ApplicationSettingsWindow_LanguageLabel, s::ApplicationSettingsWindow_ShowTrayIcon, s::ApplicationSettingsWindow_MinimizeToTrayOnStart, s::ApplicationSettingsWindow_ShowProgressInTrayIcon, TASKBAR_PROGRESS, #[cfg(windows)] s::ApplicationSettingsWindow_UseWhiteShareXIcon, s::ApplicationSettingsWindow_RememberMainWindowPosition, s::ApplicationSettingsWindow_RememberMainWindowSize],
            },
            Part {
                title: Some(s::ApplicationSettingsWindow_TrayActions),
                rows: &[s::ApplicationSettingsWindow_OnTrayIconDoubleLeftClickLabel, s::ApplicationSettingsWindow_OnTrayIconLeftClickLabel, s::ApplicationSettingsWindow_OnTrayIconMiddleClickLabel],
            },
            Part {
                title: Some(s::ApplicationSettingsWindow_Updates),
                rows: &[s::ApplicationSettingsWindow_AutomaticallyCheckForUpdates],
            },
        ],
    ),
    (
        "application.integration",
        &[
            #[cfg(windows)]
            Part {
                title: Some(s::ApplicationSettingsWindow_Windows),
                rows: &[
                    s::ApplicationSettingsForm_cbStartWithWindows_Text,
                    s::ApplicationSettingsWindow_ShowUploadWithShareXButtonInWindowsExplorerContextMenu,
                    s::ApplicationSettingsWindow_ShowShareXInSendToMenu,
                ],
            },
            #[cfg(not(windows))]
            Part {
                title: Some(mac::MacTitle),
                rows: &[mac::StartAtLogin],
            },
        ],
    ),
    (
        "application.components",
        &[
            Part {
                title: None,
                rows: &[s::Components_AutoUpdate],
            },
        ],
    ),
    (
        "application.paths",
        &[
            Part {
                title: Some(s::ApplicationSettingsWindow_ShareXPersonalFolder),
                rows: &[],
            },
            Part {
                title: Some(s::ApplicationSettingsWindow_ScreenshotsFolder),
                rows: &[s::ApplicationSettingsWindow_UseCustomScreenshotsFolder, s::ApplicationSettingsWindow_SubFolderPatternLabel, s::ApplicationSettingsWindow_SubFolderPatternForWindowLabel],
            },
        ],
    ),
    (
        "application.settings",
        &[
            Part {
                title: Some(s::ApplicationSettingsWindow_ExportAndImport),
                rows: &[],
            },
            Part {
                title: Some(s::ApplicationSettingsWindow_AutomaticCleanup),
                rows: &[s::ApplicationSettingsWindow_AutomaticallyCleanupOldBackupFiles, s::ApplicationSettingsWindow_AutomaticallyCleanupOldLogFiles, s::ApplicationSettingsWindow_NumberOfFilesToKeepLabel],
            },
        ],
    ),
    (
        "application.print",
        &[
            Part {
                title: None,
                rows: &[s::ApplicationSettingsWindow_DontShowImagePrintSettingsDialog, DONT_SHOW_PRINT_DIALOG],
            },
        ],
    ),
    (
        "application.proxy",
        &[
            Part {
                title: None,
                rows: &[s::ApplicationSettingsWindow_ProxyConfigurationLabel, s::ApplicationSettingsWindow_UsernameLabel, s::ApplicationSettingsWindow_PasswordLabel, s::ApplicationSettingsWindow_HostLabel, s::ApplicationSettingsWindow_PortLabel],
            },
        ],
    ),
    (
        "application.advanced",
        &[
            Part {
                title: Some(s::ApplicationSettingsWindow_Application),
                rows: &[s::ApplicationSettingsWindow_BinaryUnits, s::ApplicationSettingsWindow_TrayAutoExpandCaptureMenu, s::ApplicationSettingsWindow_BrowserPath, s::ApplicationSettingsWindow_SaveSettingsAfterTaskCompleted, s::ApplicationSettingsWindow_DevMode],
            },
            Part {
                title: Some(s::ApplicationSettingsWindow_AdvancedHotkeys),
                rows: &[s::ApplicationSettingsWindow_DisableHotkeys, s::ApplicationSettingsWindow_DisableHotkeysOnFullscreen, s::ApplicationSettingsWindow_HotkeyRepeatLimit],
            },
            Part {
                title: Some(s::ApplicationSettingsWindow_AdvancedClipboard),
                rows: &[s::ApplicationSettingsWindow_ShowClipboardContentViewer],
            },
            Part {
                title: Some(s::ApplicationSettingsWindow_AdvancedImage),
                rows: &[s::ApplicationSettingsWindow_RotateImageByExifOrientationData, s::ApplicationSettingsWindow_PNGStripColorSpaceInformation],
            },
            Part {
                title: Some(s::ApplicationSettingsWindow_AdvancedUpload),
                rows: &[s::ApplicationSettingsWindow_DisableUpload, s::ApplicationSettingsWindow_ShowMultiUploadWarning, port::AskAboutCopies, port::SentFolder, s::ApplicationSettingsWindow_ShowLargeFileSizeWarning],
            },
            Part {
                title: Some(s::ApplicationSettingsWindow_AdvancedPaths),
                rows: &[s::ApplicationSettingsWindow_CustomScreenshotsPath2],
            },
            Part {
                title: Some(s::ApplicationSettingsWindow_AdvancedDragAndDropWindow),
                rows: &[s::ApplicationSettingsWindow_DropSize, s::ApplicationSettingsWindow_DropOffset, s::ApplicationSettingsWindow_DropAlignment, s::ApplicationSettingsWindow_DropOpacity, s::ApplicationSettingsWindow_DropHoverOpacity],
            },
        ],
    ),
    (
        "task.advanced",
        &[
            Part {
                title: Some(s::TaskSettingsWindow_General),
                rows: &[s::TaskSettingsWindow_ProcessImagesDuringFileUpload, s::TaskSettingsWindow_ProcessImagesDuringClipboardUpload, s::TaskSettingsWindow_UseAfterCaptureTasksDuringFileUpload, s::TaskSettingsWindow_TextTaskSaveAsFile, s::TaskSettingsWindow_AutoClearClipboard],
            },
            Part {
                title: Some(s::TaskSettingsWindow_Capture),
                rows: &[s::TaskSettingsWindow_RegionCaptureDisableAnnotation],
            },
            Part {
                title: Some(s::ApplicationSettingsWindow_AdvancedUpload),
                rows: &[s::TaskSettingsWindow_ImageExtensions, s::TaskSettingsWindow_TextExtensions, s::TaskSettingsWindow_EarlyCopyURL],
            },
            Part {
                title: Some(s::TaskSettingsWindow_UploadText),
                rows: &[s::TaskSettingsWindow_TextFileExtension, s::TaskSettingsWindow_TextCustom, s::TaskSettingsWindow_TextCustomEncodeInput],
            },
            Part {
                title: Some(s::TaskSettingsWindow_AfterUpload),
                rows: &[s::TaskSettingsWindow_ResultForceHTTPS, s::TaskSettingsWindow_ClipboardContentFormat, s::TaskSettingsWindow_BalloonTipContentFormat, s::TaskSettingsWindow_OpenURLFormat, s::TaskSettingsWindow_AutoShortenURLLength, s::TaskSettingsWindow_AutoCloseAfterUploadForm],
            },
            Part {
                title: Some(s::TaskSettingsWindow_NamePattern),
                rows: &[s::TaskSettingsWindow_NamePatternMaxLength, s::TaskSettingsWindow_NamePatternMaxTitleLength],
            },
        ],
    ),
    (
        "task.task",
        &[
            Part {
                title: Some(s::TaskSettingsWindow_Task),
                rows: &[s::ApplicationSettingsWindow_Description],
            },
            Part {
                title: Some(s::TaskSettingsWindow_AfterCaptureTasks),
                rows: &[s::TaskSettingsWindow_OverrideAfterCaptureTasks],
            },
            Part {
                title: Some(s::TaskSettingsWindow_AfterUploadTasks),
                rows: &[s::TaskSettingsWindow_OverrideAfterUploadTasks],
            },
            Part {
                title: Some(s::TaskSettingsWindow_Destinations),
                rows: &[s::TaskSettingsWindow_OverrideDestinations],
            },
            Part {
                title: Some(s::TaskSettingsWindow_UploaderAccounts),
                rows: &[],
            },
            Part {
                title: Some(s::TaskSettingsWindow_ScreenshotsFolder),
                rows: &[s::TaskSettingsWindow_OverrideScreenshotsFolder],
            },
        ],
    ),
    (
        "task.upload-modlight",
        &[
            Part {
                title: None,
                rows: &[s::TaskSettingsWindow_ModlightFolder],
            },
        ],
    ),
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::qa::Look;
    use crate::settings::{GROUPS, Group, OVERRIDE_GROUPS, SettingsWindow};
    use crate::state::AppState;

    /// What the rows of a page are called, and which are titles of cards.
    fn drawn(
        ctx: &egui::Context,
        state: &mut AppState,
        section: &str,
        groups: &'static [Group],
    ) -> Vec<(bool, String)> {
        let mut window = SettingsWindow::new(section, &state.options.skin);
        window.groups = groups;
        state.windows.settings = Some(window);
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1120.0, 780.0),
            )),
            ..Default::default()
        };
        let mut heard = crate::landmarks::heard(ctx, || {
            ctx.run_ui(input, |ui| {
                crate::settings::ui(ui, state);
            })
            .drop_without_applying_deltas();
        });
        // egui draws a page twice when it has to.
        heard.dedup();
        heard
    }

    /// Every setting on every page can be found, and what can be found is there. A setting that
    /// is new, renamed or gone has to be so in the list above too.
    #[test]
    fn the_list_is_what_the_pages_show() {
        // Shown in some cases only: a copy outside an app bundle cannot open at login. And
        // a field that shows what the one above it makes, and what goes into an export.
        let elsewhere = ["Preview", "Open Modlight when you log in"];
        let choices = ["Settings", "History"];
        let mut state = crate::qa::state(&Look::default(), true);
        let ctx = egui::Context::default();
        ctx.set_fonts(crate::theme::fonts_for(&state.colors));
        let pages = |groups: &'static [Group]| groups.iter().flat_map(|g| g.sections);
        let own = pages(&OVERRIDE_GROUPS).filter(|o| pages(&GROUPS).all(|p| p.id != o.id));
        let mut wrong = Vec::new();
        for (section, groups) in pages(&GROUPS)
            .map(|p| (p.id, &GROUPS[..]))
            .chain(own.map(|p| (p.id, &OVERRIDE_GROUPS[..])))
        {
            let shown: Vec<String> = drawn(&ctx, &mut state, section, groups)
                .iter()
                .map(|(_, words)| bare(words).to_string())
                .collect();
            let listed: Vec<&str> = of(section).map(|setting| name(setting.key)).collect();
            for words in &shown {
                let left_out = elsewhere.contains(&words.as_str())
                    || words.starts_with("Only Modlight.app")
                    || (section == "application.settings" && choices.contains(&words.as_str()));
                if !left_out && !listed.contains(&words.as_str()) {
                    wrong.push(format!("{section}: \"{words}\" is not in the list"));
                }
            }
            for words in listed {
                if !elsewhere.contains(&words) && !shown.iter().any(|s| s == words) {
                    wrong.push(format!("{section}: \"{words}\" is not on the page"));
                }
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }
}

"use client";

// Not upstream: Uppy's own window in the panel's language. Uppy speaks English
// until it is given words, so the upload page of a Polish panel said "Upload 11
// files", and its refusals ("Cannot add the duplicate file ...") were English too.

import { useEffect } from "react";
import { useLocale } from "next-intl";
import { useFinger } from "./finger";

type Words = Record<string, string | Record<number, string>>;
export type UppyWords = { strings: Words; pluralize?: (n: number) => number };

/** 1 plik, 2 pliki, 5 plików, 22 pliki, 112 plików. */
export function polishForm(n: number): number {
  if (n === 1) return 0;
  const [tens, ones] = [Math.trunc(n) % 100, Math.trunc(n) % 10];
  return ones >= 2 && ones <= 4 && (tens < 12 || tens > 14) ? 1 : 2;
}

const files = (one: string, few: string, many: string) => ({ 0: one, 1: few, 2: many });

/** Of @uppy/core and @uppy/dashboard, without what only its cloud sources say. */
export const POLISH: UppyWords = {
  pluralize: polishForm,
  strings: {
    closeModal: "Zamknij okno",
    addMoreFiles: "Dodaj więcej plików",
    addingMoreFiles: "Dodawanie kolejnych plików",
    importFrom: "Importuj z: %{name}",
    dashboardWindowTitle: "Okno wysyłania (Escape zamyka)",
    dashboardTitle: "Wysyłanie plików",
    copyLinkToClipboardSuccess: "Skopiowano link.",
    copyLinkToClipboardFallback: "Skopiuj poniższy adres",
    copyLink: "Kopiuj link",
    back: "Wstecz",
    removeFile: "Usuń plik",
    editFile: "Edytuj plik",
    editImage: "Edytuj obraz",
    editing: "Edytowanie: %{file}",
    error: "Błąd",
    finishEditingFile: "Zakończ edycję pliku",
    saveChanges: "Zapisz zmiany",
    myDevice: "To urządzenie",
    dropHint: "Upuść pliki tutaj",
    uploadComplete: "Wysłano",
    uploadPaused: "Wysyłanie wstrzymane",
    resumeUpload: "Wznów wysyłanie",
    pauseUpload: "Wstrzymaj wysyłanie",
    retryUpload: "Wyślij ponownie",
    cancelUpload: "Anuluj wysyłanie",
    xFilesSelected: files(
      "Wybrano %{smart_count} plik",
      "Wybrano %{smart_count} pliki",
      "Wybrano %{smart_count} plików",
    ),
    uploadingXFiles: files(
      "Wysyłanie %{smart_count} pliku",
      "Wysyłanie %{smart_count} plików",
      "Wysyłanie %{smart_count} plików",
    ),
    processingXFiles: files(
      "Przetwarzanie %{smart_count} pliku",
      "Przetwarzanie %{smart_count} plików",
      "Przetwarzanie %{smart_count} plików",
    ),
    poweredBy: "Działa dzięki %{uppy}",
    addMore: "Dodaj więcej",
    editFileWithFilename: "Edytuj plik %{file}",
    save: "Zapisz",
    cancel: "Anuluj",
    dropPasteFiles: "Upuść pliki tutaj albo %{browseFiles}",
    dropPasteFolders: "Upuść pliki tutaj albo %{browseFolders}",
    dropPasteBoth: "Upuść pliki tutaj, %{browseFiles} albo %{browseFolders}",
    dropPasteImportFiles: "Upuść pliki tutaj, %{browseFiles} albo zaimportuj je z:",
    dropPasteImportFolders: "Upuść pliki tutaj, %{browseFolders} albo zaimportuj je z:",
    dropPasteImportBoth: "Upuść pliki tutaj, %{browseFiles}, %{browseFolders} albo zaimportuj je z:",
    importFiles: "Importuj pliki z:",
    browseFiles: "wybierz pliki",
    browseFolders: "wybierz folder",
    recoveredXFiles: files(
      "Jednego pliku nie udało się odzyskać w całości. Wybierz go ponownie i wznów wysyłanie.",
      "%{smart_count} plików nie udało się odzyskać w całości. Wybierz je ponownie i wznów wysyłanie.",
      "%{smart_count} plików nie udało się odzyskać w całości. Wybierz je ponownie i wznów wysyłanie.",
    ),
    recoveredAllFiles: "Odzyskano wszystkie pliki. Możesz wznowić wysyłanie.",
    sessionRestored: "Przywrócono sesję",
    reSelect: "Wybierz ponownie",
    missingRequiredMetaFields: files(
      "Brakuje wymaganego pola: %{fields}.",
      "Brakuje wymaganych pól: %{fields}.",
      "Brakuje wymaganych pól: %{fields}.",
    ),
    takePictureBtn: "Zrób zdjęcie",
    recordVideoBtn: "Nagraj film",
    uploading: "Wysyłanie",
    complete: "Gotowe",
    uploadFailed: "Nie udało się wysłać",
    paused: "Wstrzymano",
    retry: "Spróbuj ponownie",
    pause: "Wstrzymaj",
    resume: "Wznów",
    done: "Gotowe",
    filesUploadedOfTotal: files(
      "Wysłano %{complete} z %{smart_count} pliku",
      "Wysłano %{complete} z %{smart_count} plików",
      "Wysłano %{complete} z %{smart_count} plików",
    ),
    dataUploadedOfTotal: "%{complete} z %{total}",
    dataUploadedOfUnknown: "%{complete}",
    xTimeLeft: "zostało %{time}",
    uploadXFiles: files(
      "Wyślij %{smart_count} plik",
      "Wyślij %{smart_count} pliki",
      "Wyślij %{smart_count} plików",
    ),
    uploadXNewFiles: files(
      "Wyślij jeszcze %{smart_count} plik",
      "Wyślij jeszcze %{smart_count} pliki",
      "Wyślij jeszcze %{smart_count} plików",
    ),
    upload: "Wyślij",
    xMoreFilesAdded: files(
      "Dodano jeszcze %{smart_count} plik",
      "Dodano jeszcze %{smart_count} pliki",
      "Dodano jeszcze %{smart_count} plików",
    ),
    showErrorDetails: "Pokaż szczegóły błędu",

    addBulkFilesFailed: files(
      "Nie udało się dodać %{smart_count} pliku z powodu błędu",
      "Nie udało się dodać %{smart_count} plików z powodu błędów",
      "Nie udało się dodać %{smart_count} plików z powodu błędów",
    ),
    youCanOnlyUploadX: files(
      "Możesz wysłać tylko %{smart_count} plik",
      "Możesz wysłać tylko %{smart_count} pliki",
      "Możesz wysłać tylko %{smart_count} plików",
    ),
    youHaveToAtLeastSelectX: files(
      "Wybierz co najmniej %{smart_count} plik",
      "Wybierz co najmniej %{smart_count} pliki",
      "Wybierz co najmniej %{smart_count} plików",
    ),
    aggregateExceedsSize: "Wybrane pliki mają %{size}, a dozwolone jest najwyżej %{sizeAllowed}",
    exceedsSize: "%{file} przekracza dozwolony rozmiar %{size}",
    missingRequiredMetaField: "Brakuje wymaganych pól",
    missingRequiredMetaFieldOnFile: "Brakuje wymaganych pól w pliku %{fileName}",
    inferiorSize: "Ten plik jest mniejszy niż dozwolone %{size}",
    youCanOnlyUploadFileTypes: "Możesz wysłać tylko: %{types}",
    noMoreFilesAllowed: "Nie można dodać więcej plików",
    noDuplicates: "Plik „%{fileName}” jest już na liście",
    failedToUpload: "Nie udało się wysłać pliku %{file}",
    noInternetConnection: "Brak połączenia z internetem",
    connectedToInternet: "Połączono z internetem",
    loading: "Wczytywanie...",
    emptyFolderAdded: "Folder jest pusty, nie dodano żadnego pliku",
    addedNumFiles: "Liczba dodanych plików: %{numFiles}",
    folderAlreadyAdded: "Folder „%{folder}” już dodano",
    folderAdded: files(
      "Dodano %{smart_count} plik z folderu %{folder}",
      "Dodano %{smart_count} pliki z folderu %{folder}",
      "Dodano %{smart_count} plików z folderu %{folder}",
    ),
    additionalRestrictionsFailed: "Liczba niespełnionych warunków: %{count}",
    unnamed: "Bez nazwy",
    pleaseWait: "Czekaj",
  },
};

/** What Uppy says by itself. */
const ENGLISH: UppyWords = { strings: {} };

/** On a phone, where nothing can be dropped: "Drop files here or" goes, what is pressed stays. */
const FINGER: Record<"en" | "pl", Words> = {
  en: {
    dropPasteFiles: "%{browseFiles}",
    dropPasteFolders: "%{browseFolders}",
    dropPasteBoth: "%{browseFiles} or %{browseFolders}",
    browseFiles: "Choose files",
    browseFolders: "choose a folder",
  },
  pl: {
    dropPasteFiles: "%{browseFiles}",
    dropPasteFolders: "%{browseFolders}",
    dropPasteBoth: "%{browseFiles} albo %{browseFolders}",
    browseFiles: "Wybierz pliki",
    browseFolders: "wybierz folder",
  },
};

export function uppyWords(locale: string, finger = false): UppyWords {
  const words = locale === "pl" ? POLISH : ENGLISH;
  if (!finger) return words;
  return { ...words, strings: { ...words.strings, ...FINGER[locale === "pl" ? "pl" : "en"] } };
}

/** Keeps `uppy`, and the window it is shown in, in the language of the panel. */
export function useUppyWords(uppy: { setOptions(options: { locale: UppyWords }): void } | null): void {
  const locale = useLocale();
  const finger = useFinger();
  useEffect(() => {
    uppy?.setOptions({ locale: uppyWords(locale, finger) });
  }, [uppy, locale, finger]);
}

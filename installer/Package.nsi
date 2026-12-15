Unicode true
RequestExecutionLevel user
ManifestDPIAware true
SetCompressor /SOLID lzma
!include MUI2.nsh
!include LogicLib.nsh
!include FileFunc.nsh
!include x64.nsh
!define ROOT "C:\Glebus\AI-Agent"
!define ARP "Software\Microsoft\Windows\CurrentVersion\Uninstall\GlebusAI-Agent"
!define APP "GlebusAIAgent.exe"
!define MUI_ICON "..\src-tauri\icons\icon.ico"
!define MUI_UNICON "..\src-tauri\icons\icon.ico"
Name "Glebus AI-Agent ${VERSION}"
OutFile "..\dist-app\GlebusAI-Agent-Offline.exe"
InstallDir "${ROOT}"
!define MUI_WELCOMEPAGE_TITLE "Установка Glebus AI-Agent ${VERSION}"
!define MUI_WELCOMEPAGE_TEXT "Приложение будет установлено в ${ROOT}. Перед обновлением закройте Glebus AI-Agent, в том числе в области уведомлений.$\r$\n$\r$\nЧаты, настройки и изображения предыдущей версии будут перенесены из AppData в папку Data при первой установке.$\r$\n$\r$\nДля работы нужен Microsoft Edge WebView2."
!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_INSTFILES
!define MUI_FINISHPAGE_RUN "$INSTDIR\${APP}"
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_UNPAGE_FINISH
!insertmacro MUI_LANGUAGE "Russian"
Var Purge

; Do not redirect installation or deletion through a directory junction.
!macro CheckDir DIR
  System::Call 'kernel32::GetFileAttributesW(w "${DIR}") i.r0'
  ${If} $0 != -1
    IntOp $0 $0 & 0x400
    ${If} $0 != 0
      MessageBox MB_ICONSTOP "Папка ${DIR} является ссылкой. Операция отменена."
      Abort
    ${EndIf}
  ${EndIf}
!macroend
!macro CheckRoot
  !insertmacro CheckDir "C:\Glebus"
  !insertmacro CheckDir "${ROOT}"
  !insertmacro CheckDir "${ROOT}\Data"
  !insertmacro CheckDir "${ROOT}\Data\images"
  !insertmacro CheckDir "${ROOT}\Data\originals"
!macroend

Function .onInit
  StrCpy $INSTDIR "${ROOT}"
  ${IfNot} ${RunningX64}
    MessageBox MB_ICONSTOP "Для установки нужна 64-разрядная версия Windows."
    Abort
  ${EndIf}
  !insertmacro CheckRoot
  ; Never adopt an unrelated data directory for a later full uninstall.
  ${If} ${FileExists} "$INSTDIR\Data\*.*"
  ${AndIfNot} ${FileExists} "$INSTDIR\Data\.glebus"
  ${AndIfNot} ${FileExists} "$INSTDIR\Data\.glebus-installing"
    MessageBox MB_ICONSTOP "Папка $INSTDIR\Data занята. Сохраните её содержимое в другом месте перед продолжением."
    Abort
  ${EndIf}
FunctionEnd

; Move only known legacy entries, never overwrite a newer profile. A retry resumes a partial move.
!macro Migrate ITEM
  ${If} ${FileExists} "$APPDATA\com.glebus.aiagent\${ITEM}"
  ${AndIfNot} ${FileExists} "$INSTDIR\Data\${ITEM}"
    ClearErrors
    Rename "$APPDATA\com.glebus.aiagent\${ITEM}" "$INSTDIR\Data\${ITEM}"
    ${If} ${Errors}
      MessageBox MB_ICONSTOP "Не удалось перенести ${ITEM} из AppData. Закройте приложение, проверьте права доступа и повторите установку."
      Abort
    ${EndIf}
  ${EndIf}
!macroend

Section "Glebus AI-Agent"
  SetShellVarContext current
  SetOutPath "$INSTDIR"
  ClearErrors
  CreateDirectory "$INSTDIR\Data"
  ${If} ${Errors}
    MessageBox MB_ICONSTOP "Не удалось создать $INSTDIR\Data. Проверьте права на запись."
    Abort
  ${EndIf}
  ${IfNot} ${FileExists} "$INSTDIR\Data\.glebus"
    FileOpen $1 "$INSTDIR\Data\.glebus-installing" w
    FileWrite $1 "Glebus AI-Agent"
    FileClose $1
    ${If} ${Errors}
      Abort "Не удалось подготовить папку данных."
    ${EndIf}
  ${EndIf}
  ClearErrors
  SetOverwrite on
  File /oname=GlebusAIAgent.new "..\dist-app\GlebusAIAgent.exe"
  ${If} ${Errors}
    Abort "Не удалось распаковать приложение."
  ${EndIf}
  File /oname=Glebus.ui.new "..\dist-app\Glebus.ui"
  ${If} ${Errors}
    Delete "$INSTDIR\GlebusAIAgent.new"
    Abort "Не удалось распаковать интерфейс."
  ${EndIf}
  ; Keep the previous executable until extraction succeeds. A running app locks its image.
  retryReplace:
  System::Call 'kernel32::MoveFileExW(w "$INSTDIR\GlebusAIAgent.new", w "$INSTDIR\${APP}", i 9) i.r0'
  ${If} $0 == 0
    MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION "Не удалось обновить приложение. Закройте его через меню «Выход» и повторите попытку." IDRETRY retryReplace
    Delete "$INSTDIR\GlebusAIAgent.new"
    Delete "$INSTDIR\Glebus.ui.new"
    Abort
  ${EndIf}
  System::Call 'kernel32::MoveFileExW(w "$INSTDIR\Glebus.ui.new", w "$INSTDIR\Glebus.ui", i 9) i.r0'
  ${If} $0 == 0
    MessageBox MB_ICONSTOP "Не удалось заменить интерфейс. Закройте приложение и повторите установку."
    Abort
  ${EndIf}
  ClearErrors
  WriteUninstaller "$INSTDIR\Uninstall.exe"
  ${If} ${Errors}
    Abort "Не удалось создать программу удаления."
  ${EndIf}
  ${IfNot} ${FileExists} "$INSTDIR\Data\.glebus"
    !insertmacro CheckDir "$APPDATA\com.glebus.aiagent"
    !insertmacro CheckDir "$APPDATA\com.glebus.aiagent\images"
    !insertmacro CheckDir "$APPDATA\com.glebus.aiagent\originals"
    !insertmacro Migrate "images"
    !insertmacro Migrate "originals"
    !insertmacro Migrate "chats.json"
    !insertmacro Migrate "config.json"
    !insertmacro Migrate "last-panic.log"
    ClearErrors
    Rename "$INSTDIR\Data\.glebus-installing" "$INSTDIR\Data\.glebus"
    ${If} ${Errors}
      Abort "Не удалось записать данные установки."
    ${EndIf}
  ${EndIf}
  WriteRegStr HKCU "${ARP}" "DisplayName" "Glebus AI-Agent"
  WriteRegStr HKCU "${ARP}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${ARP}" "DisplayIcon" "$INSTDIR\${APP}"
  WriteRegStr HKCU "${ARP}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${ARP}" "UninstallString" '$\"$INSTDIR\Uninstall.exe$\"'
  CreateShortcut "$SMPROGRAMS\Glebus AI-Agent.lnk" "$INSTDIR\${APP}"
  CreateShortcut "$DESKTOP\Glebus AI-Agent.lnk" "$INSTDIR\${APP}"
SectionEnd

Function un.onInit
  ${If} $INSTDIR != "${ROOT}"
    MessageBox MB_ICONSTOP "Не найдена папка установки Glebus AI-Agent."
    Abort
  ${EndIf}
  !insertmacro CheckRoot
  StrCpy $Purge 0
  ${GetParameters} $0
  ${If} $0 == "/KEEPDATA"
    Return
  ${ElseIf} $0 != "/PURGE"
    MessageBox MB_YESNOCANCEL|MB_ICONQUESTION "Удалить Glebus AI-Agent? Сохранить чаты и агентов для повторной установки?$\r$\n$\r$\nДа — сохранить данные.$\r$\nНет — удалить все данные." IDYES keep IDNO purge
    Abort
  ${EndIf}
  purge:
    MessageBox MB_YESNO|MB_DEFBUTTON2|MB_ICONEXCLAMATION "Удалить приложение, чаты, настройки, агентов и их изображения без возможности восстановления?" IDYES confirmed
    Abort
  confirmed:
    StrCpy $Purge 1
  keep:
FunctionEnd

Section "Uninstall"
  SetShellVarContext current
  SetOutPath "$TEMP"
  StrCpy $1 50
  waitForExit:
    ClearErrors
    Delete "$INSTDIR\${APP}"
    ${If} ${Errors}
      Sleep 100
      IntOp $1 $1 - 1
      IntCmp $1 0 retry retry waitForExit
      retry:
      MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION "Закройте Glebus AI-Agent через меню «Выход» и повторите попытку." IDRETRY waitForExit
      Abort
    ${EndIf}
  Delete "$INSTDIR\Glebus.ui"
  Delete "$INSTDIR\Glebus.ui.new"
  ${If} $Purge == 1
  ${AndIf} ${FileExists} "$INSTDIR\Data\.glebus"
    ClearErrors
    Delete "$INSTDIR\Data\config.json"
    Delete "$INSTDIR\Data\chats.json"
    Delete "$INSTDIR\Data\last-panic.log"
    Delete "$INSTDIR\Data\images\*.png"
    Delete "$INSTDIR\Data\originals\*.png"
    Delete "$INSTDIR\Data\images\*.gif"
    Delete "$INSTDIR\Data\originals\*.gif"
    Delete "$INSTDIR\Data\images\*.svg"
    Delete "$INSTDIR\Data\originals\*.svg"
    Delete "$INSTDIR\Data\images\*.webp"
    Delete "$INSTDIR\Data\originals\*.webp"
    Delete "$INSTDIR\Data\images\*.jpg"
    Delete "$INSTDIR\Data\originals\*.jpg"
    Delete "$INSTDIR\Data\images\*.jpeg"
    Delete "$INSTDIR\Data\originals\*.jpeg"
    ${If} ${Errors}
      Abort "Не все данные удалось удалить. Закройте открытые файлы и повторите удаление."
    ${EndIf}
    Delete "$INSTDIR\Data\.glebus"
    RMDir "$INSTDIR\Data\images"
    RMDir "$INSTDIR\Data\originals"
    RMDir "$INSTDIR\Data"
  ${EndIf}
  Delete "$DESKTOP\Glebus AI-Agent.lnk"
  Delete "$SMPROGRAMS\Glebus AI-Agent.lnk"
  DeleteRegKey HKCU "${ARP}"
  Delete "$INSTDIR\Uninstall.exe"
  RMDir "$INSTDIR"
  RMDir "C:\Glebus"
SectionEnd

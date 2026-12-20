; The desktop app's Windows installer (NSIS), a Handlebars template the Tauri CLI fills in and compiles
; (src-tauri/tauri.windows.conf.json, bundle.windows.nsis.template; apps/desktop/scripts/bundle-windows.sh).
; It is the template of tauri-bundler 2.11.1 (the bundler of @tauri-apps/cli 2.13.1; MIT or Apache-2.0, The
; Tauri Programme within The Commons Conservancy), changed in six places, each marked "Lataris:":
;   1. SetDateSave off: the installer stores no file dates, so two builds of one commit are the same bytes;
;      installed files are dated by the installation.
;   2. A per-user installation goes to %LOCALAPPDATA%\Programs\Lataris (where Windows puts per-user programs),
;      not %LOCALAPPDATA%\Lataris; installMode is currentUser, so no administrator is asked.
;   3. The Restart Manager macros come from windows/RestartManager.nsh beside this file, because the pinned
;      build image's NSIS (3.08) has no Include\Win\RestartManager.nsh.
;   4. The install folders are created in a sorted order (resources_ancestors), not in the bundler's
;      HashSet order (resources_dirs), which differs from run to run.
;   5. The uninstaller also deletes bin\ltr-miner.exe and bin\ltr-miner.exe.part: the installer carries no miner, but the app
;      copies the one the person chose into bin\ (docs/DESKTOP.md, "Mining"), and the folder cannot go while it is there.
;   6. An install folder outside the user's own folders is refused or made private (SecureInstallDir).
; When the Tauri CLI is upgraded, take its bundler's installer.nsi again and repeat the six changes.

Target {{installer_target}}
Unicode {{unicode}}
ManifestDPIAware true
; Add in `dpiAwareness` `PerMonitorV2` to manifest for Windows 10 1607+ (note this should not affect lower versions since they should be able to ignore this and pick up `dpiAware` `true` set by `ManifestDPIAware true`)
; Currently undocumented on NSIS's website but is in the Docs folder of source tree, see
; https://github.com/kichik/nsis/blob/5fc0b87b819a9eec006df4967d08e522ddd651c9/Docs/src/attributes.but#L286-L300
; https://github.com/tauri-apps/tauri/pull/10106
ManifestDPIAwareness PerMonitorV2

!if "{{compression}}" == "none"
  SetCompress off
!else
  ; Set the compression algorithm. We default to LZMA.
  SetCompressor /SOLID "{{compression}}"
!endif

; Lataris: no file dates in the installer (each File would carry the build machine's modification time)
SetDateSave off

; Keep above !include to stay ahead of any plugin command
; see https://github.com/tauri-apps/tauri/pull/15422#discussion_r3289239624
{{#if signed_plugins_path}}
!addplugindir "{{signed_plugins_path}}"
{{else}}
{{#each additional_plugins_paths}}
!addplugindir "{{this}}"
{{/each}}
{{/if}}

!include MUI2.nsh
!include FileFunc.nsh
!include x64.nsh
!include WordFunc.nsh
!include "FileAssociation.nsh"
!include "Win\COM.nsh"
!include "Win\Propkey.nsh"
; Lataris: the Restart Manager macros from this directory (NSIS 3.08 has no Win\RestartManager.nsh)
!include "{{tauri_dir}}/windows/RestartManager.nsh"
!include "StrFunc.nsh"
${StrCase}
${StrLoc}

; The tauri directory, i.e. the one holding `tauri.conf.json`. Defined here
; rather than with the other defines below because the installer hooks are
; included on the next line and a hook can only use what is already defined,
; and pointing at a file kept next to the config is what a hook needs it for:
;   !define MUI_UNICON "${TAURIDIR}\nsis\uninstall.ico"
{{#if tauri_dir}}
!define TAURIDIR "{{tauri_dir}}"
{{/if}}

{{#if installer_hooks}}
!include "{{installer_hooks}}"
{{/if}}

!define MANUFACTURER "{{manufacturer}}"
!define PRODUCTNAME "{{product_name}}"
!define VERSION "{{version}}"
!define VERSIONWITHBUILD "{{version_with_build}}"
!define HOMEPAGE "{{homepage}}"
!define INSTALLMODE "{{install_mode}}"
!define LICENSE "{{license}}"
!define INSTALLERICON "{{installer_icon}}"
!define SIDEBARIMAGE "{{sidebar_image}}"
!define HEADERIMAGE "{{header_image}}"
!define UNINSTALLERICON "{{uninstaller_icon}}"
!define UNINSTALLERHEADERIMAGE "{{uninstaller_header_image}}"
!define MAINBINARYNAME "{{main_binary_name}}"
!define MAINBINARYSRCPATH "{{main_binary_path}}"
!define BUNDLEID "{{bundle_id}}"
!define COPYRIGHT "{{copyright}}"
!define OUTFILE "{{out_file}}"
!define ARCH "{{arch}}"
!define ALLOWDOWNGRADES "{{allow_downgrades}}"
!define DISPLAYLANGUAGESELECTOR "{{display_language_selector}}"
!define INSTALLWEBVIEW2MODE "{{install_webview2_mode}}"
!define WEBVIEW2INSTALLERARGS "{{webview2_installer_args}}"
!define WEBVIEW2BOOTSTRAPPERPATH "{{webview2_bootstrapper_path}}"
!define WEBVIEW2INSTALLERPATH "{{webview2_installer_path}}"
!define MINIMUMWEBVIEW2VERSION "{{minimum_webview2_version}}"
!define WINDOWSUNINSTKEY "Software\Microsoft\Windows\CurrentVersion\Uninstall"
!define UNINSTKEY "${WINDOWSUNINSTKEY}\${PRODUCTNAME}"
!define MANUKEY "Software\${MANUFACTURER}"
!define MANUPRODUCTKEY "${MANUKEY}\${PRODUCTNAME}"
!define UNINSTALLERSIGNCOMMAND "{{uninstaller_sign_cmd}}"
!define ESTIMATEDSIZE "{{estimated_size}}"
!define STARTMENUFOLDER "{{start_menu_folder}}"

# additional plugins
;
; Keep above the includes below, they use plugin commands
!addplugindir "${ADDITIONALPLUGINSPATH}"

; Command line arguments without the executable path
Var InstallerArgs

; Command line flags, set to 1 when the flag was passed to the installer
Var PassiveMode    ; /P
Var UpdateMode     ; /UPDATE
Var NoShortcutMode ; /NS

; Start menu folder picked in the start menu page,
; also used by the uninstaller to find the shortcut to delete
Var AppStartMenuFolder

; Uninstall registry key of a previous WiX installation,
; empty when we are not migrating away from WiX
Var WixUninstallKey

; Install directory of a previous installation, read from the registry
Var PreviousInstallDir

; Main binary name of a previous installation, read from the registry.
; We used to use the product name as main binary name,
; so this is not necessarily `${MAINBINARYNAME}.exe`
Var OldMainBinaryName

; Install directory passed with `/D=`, empty if there is none.
; Kept because `MULTIUSER_INIT` overwrites $INSTDIR when install mode is `both`
Var CmdLineInstallDir

; Version of a previous installation, empty if there is none
Var ExistingVersion

; How ${VERSION} compares to the version of a previous installation,
; 0 if equal, 1 if we are upgrading and -1 if we are downgrading
Var VersionCompareResult

; Macros and variables only, with no instructions and no dependency on installer
; state, so that they stay safe to include from anywhere in a template
!include "console.nsh"
!include "context.nsh"
!include "dpi.nsh"
!include "process.nsh"
!include "shell.nsh"

; Functions built on top of the macros above
!include "shortcuts.nsh"

Name "${PRODUCTNAME}"
BrandingText "${COPYRIGHT}"
OutFile "${OUTFILE}"

; We don't actually use this value as default install path,
; it's just for nsis to append the product name folder in the directory selector
; https://nsis.sourceforge.io/Reference/InstallDir
!define PLACEHOLDER_INSTALL_DIR "placeholder\${PRODUCTNAME}"
InstallDir "${PLACEHOLDER_INSTALL_DIR}"

VIProductVersion "${VERSIONWITHBUILD}"
VIAddVersionKey "ProductName" "${PRODUCTNAME}"
VIAddVersionKey "FileDescription" "${PRODUCTNAME}"
VIAddVersionKey "LegalCopyright" "${COPYRIGHT}"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "ProductVersion" "${VERSION}"

; Uninstaller signing command
!if "${UNINSTALLERSIGNCOMMAND}" != ""
  !uninstfinalize '${UNINSTALLERSIGNCOMMAND}'
!endif

; Handle install mode, `perUser`, `perMachine` or `both`
!if "${INSTALLMODE}" == "perMachine"
  RequestExecutionLevel admin
!endif

!if "${INSTALLMODE}" == "currentUser"
  RequestExecutionLevel user
!endif

!if "${INSTALLMODE}" == "both"
  !define MULTIUSER_MUI
  !define MULTIUSER_INSTALLMODE_INSTDIR "${PRODUCTNAME}"
  !define MULTIUSER_INSTALLMODE_COMMANDLINE
  !if "${ARCH}" == "x64"
    !define MULTIUSER_USE_PROGRAMFILES64
  !else if "${ARCH}" == "arm64"
    !define MULTIUSER_USE_PROGRAMFILES64
  !endif
  !define MULTIUSER_INSTALLMODE_DEFAULT_REGISTRY_KEY "${UNINSTKEY}"
  !define MULTIUSER_INSTALLMODE_DEFAULT_REGISTRY_VALUENAME "CurrentUser"
  !define MULTIUSER_INSTALLMODEPAGE_SHOWUSERNAME
  !define MULTIUSER_INSTALLMODE_FUNCTION SetMultiUserInstallLocation
  !define MULTIUSER_EXECUTIONLEVEL Highest
  !include MultiUser.nsh
!endif

; Installer icon, unless an installer hook already defined one
!if "${INSTALLERICON}" != ""
  !ifndef MUI_ICON
    !define MUI_ICON "${INSTALLERICON}"
  !endif
!endif

; Installer sidebar image
!if "${SIDEBARIMAGE}" != ""
  !define MUI_WELCOMEFINISHPAGE_BITMAP "${SIDEBARIMAGE}"
!endif

; Enable header images for installer and uninstaller pages when either image is configured.
!if "${HEADERIMAGE}" != ""
  !define MUI_HEADERIMAGE
!else if "${UNINSTALLERHEADERIMAGE}" != ""
  !define MUI_HEADERIMAGE
!endif

; Installer header image
!if "${HEADERIMAGE}" != ""
  !define MUI_HEADERIMAGE_BITMAP "${HEADERIMAGE}"
!endif

; Uninstaller header image
!if "${UNINSTALLERHEADERIMAGE}" != ""
  !define MUI_HEADERIMAGE_UNBITMAP "${UNINSTALLERHEADERIMAGE}"
!endif

; Uninstaller icon, unless an installer hook already defined one
!if "${UNINSTALLERICON}" != ""
  !ifndef MUI_UNICON
    !define MUI_UNICON "${UNINSTALLERICON}"
  !endif
!endif

; Define registry key to store installer language
!define MUI_LANGDLL_REGISTRY_ROOT "HKCU"
!define MUI_LANGDLL_REGISTRY_KEY "${MANUPRODUCTKEY}"
!define MUI_LANGDLL_REGISTRY_VALUENAME "Installer Language"

; Installer pages, must be ordered as they appear
; 1. Welcome Page
!define MUI_PAGE_CUSTOMFUNCTION_PRE SkipIfPassive
!insertmacro MUI_PAGE_WELCOME

; 2. License Page (if defined)
!if "${LICENSE}" != ""
  !define MUI_PAGE_CUSTOMFUNCTION_PRE SkipIfPassive
  !insertmacro MUI_PAGE_LICENSE "${LICENSE}"
!endif

; 3. Install mode (if it is set to `both`)
!if "${INSTALLMODE}" == "both"
  !define MUI_PAGE_CUSTOMFUNCTION_PRE SkipIfPassive
  !insertmacro MULTIUSER_PAGE_INSTALLMODE
!endif

; 4. Custom page to ask user if he wants to reinstall/uninstall
;    only if a previous installation was detected
!include "pages\reinstall.nsh"
Page custom PageReinstall PageLeaveReinstall

; 5. Choose install directory page
!define MUI_PAGE_CUSTOMFUNCTION_PRE SkipIfPassive
!insertmacro MUI_PAGE_DIRECTORY

; 6. Start menu shortcut page
!if "${STARTMENUFOLDER}" != ""
  !define MUI_PAGE_CUSTOMFUNCTION_PRE SkipIfPassive
  !define MUI_STARTMENUPAGE_DEFAULTFOLDER "${STARTMENUFOLDER}"
!else
  !define MUI_PAGE_CUSTOMFUNCTION_PRE Skip
!endif
!insertmacro MUI_PAGE_STARTMENU Application $AppStartMenuFolder

; 7. Installation page
!insertmacro MUI_PAGE_INSTFILES

; 8. Finish page
;
; Don't auto jump to finish page after installation page,
; because the installation page has useful info that can be used debug any issues with the installer.
!define MUI_FINISHPAGE_NOAUTOCLOSE
; Use show readme button in the finish page as a button create a desktop shortcut
!define MUI_FINISHPAGE_SHOWREADME
!define MUI_FINISHPAGE_SHOWREADME_TEXT "$(createDesktop)"
!define MUI_FINISHPAGE_SHOWREADME_FUNCTION CreateOrUpdateDesktopShortcut
; Show run app after installation.
!define MUI_FINISHPAGE_RUN
!define MUI_FINISHPAGE_RUN_FUNCTION RunMainBinary
!define MUI_PAGE_CUSTOMFUNCTION_PRE SkipIfPassive
; Allow hooks to `!undef` or redefine the finish page defines above
!ifmacrodef NSIS_HOOK_PREFINISHPAGE
  !insertmacro NSIS_HOOK_PREFINISHPAGE
!endif
!insertmacro MUI_PAGE_FINISH

Function RunMainBinary
  nsis_tauri_utils::RunAsUser "$INSTDIR\${MAINBINARYNAME}.exe" ""
FunctionEnd

; Uninstaller Pages
; 1. Confirm uninstall page
!include "pages\uninstall-confirm.nsh"
!define MUI_PAGE_CUSTOMFUNCTION_SHOW un.ConfirmShow
!define MUI_PAGE_CUSTOMFUNCTION_LEAVE un.ConfirmLeave
!define MUI_PAGE_CUSTOMFUNCTION_PRE un.SkipIfPassive
!insertmacro MUI_UNPAGE_CONFIRM

; 2. Uninstalling Page
!insertmacro MUI_UNPAGE_INSTFILES

;Languages
; PageReinstall reads the misspelled `choowHowToInstall` as a fallback, and makensis warns
; about a language string that is read but never set, so default it to an empty string for
; every language. This runs before the language files are included, so a custom language
; file that only defines the old spelling overrides the default and the fallback shows its
; text. `0` as the language id means the language inserted right above.
; TODO: remove the `choowHowToInstall` fallback in a future major version
{{#each languages}}
!insertmacro MUI_LANGUAGE "{{this}}"
LangString choowHowToInstall 0 ""
{{/each}}
!insertmacro MUI_RESERVEFILE_LANGDLL
{{#each language_files}}
  !include "{{this}}"
{{/each}}

Function .onInit
  ${GetParameters} $InstallerArgs
  ${GetOptions} $InstallerArgs "/P" $PassiveMode
  ${IfNot} ${Errors}
    StrCpy $PassiveMode 1
  ${EndIf}

  ${GetOptions} $InstallerArgs "/NS" $NoShortcutMode
  ${IfNot} ${Errors}
    StrCpy $NoShortcutMode 1
  ${EndIf}

  ${GetOptions} $InstallerArgs "/UPDATE" $UpdateMode
  ${IfNot} ${Errors}
    StrCpy $UpdateMode 1
  ${EndIf}

  !if "${DISPLAYLANGUAGESELECTOR}" == "true"
    !insertmacro MUI_LANGDLL_DISPLAY
  !endif

  !insertmacro SetContext

  ${If} $INSTDIR != "${PLACEHOLDER_INSTALL_DIR}"
    ; Remember the install dir passed with `/D=`,
    ; `MULTIUSER_INIT` overwrites $INSTDIR when install mode is `both`
    StrCpy $CmdLineInstallDir $INSTDIR
  ${Else}
    ; Set default install location
    !if "${INSTALLMODE}" == "perMachine"
      ${If} ${RunningX64}
        !if "${ARCH}" == "x64"
          StrCpy $INSTDIR "$PROGRAMFILES64\${PRODUCTNAME}"
        !else if "${ARCH}" == "arm64"
          StrCpy $INSTDIR "$PROGRAMFILES64\${PRODUCTNAME}"
        !else
          StrCpy $INSTDIR "$PROGRAMFILES32\${PRODUCTNAME}"
        !endif
      ${Else}
        StrCpy $INSTDIR "$PROGRAMFILES\${PRODUCTNAME}"
      ${EndIf}
    !else if "${INSTALLMODE}" == "currentUser"
      ; Lataris: per-user programs live in %LOCALAPPDATA%\Programs
      StrCpy $INSTDIR "$LOCALAPPDATA\Programs\${PRODUCTNAME}"
    !endif

    Call RestorePreviousInstallLocation
  ${EndIf}


  !if "${INSTALLMODE}" == "both"
    !insertmacro MULTIUSER_INIT
  !endif

  ; Abort downgrades if they are disabled, in the modes that skip the reinstall page choice:
  ; silent, passive and update
  !if "${ALLOWDOWNGRADES}" == "false"
  ${If} ${Silent}
  ${OrIf} $PassiveMode = 1
  ${OrIf} $UpdateMode = 1
    ; Compare with the same installation the reinstall page would: a WiX one first
    Call FindWixInstall
    ${If} $WixSearchResult != ""
      ReadRegStr $ExistingVersion HKLM "$WixSearchResult" "DisplayVersion"
    ${Else}
      ReadRegStr $ExistingVersion SHCTX "${UNINSTKEY}" "DisplayVersion"
    ${EndIf}
    nsis_tauri_utils::SemverCompare "${VERSION}" $ExistingVersion
    Pop $VersionCompareResult
    ; If downgrading
    ${If} $VersionCompareResult = -1
      ${If} ${Silent}
        !insertmacro WriteErrorToConsole "$(silentDowngrades)"
      ${Else}
        MessageBox MB_ICONSTOP "$(silentDowngrades)"
      ${EndIf}
      Abort
    ${EndIf}
  ${EndIf}
  !endif
FunctionEnd

; Sections run in the order they are declared,
; so this has to stay above `Section Install`
!include "webview2.nsh"

; Size of the installation in KB and the amount of files and directories
; it contains, only the size is used but `${GetSize}` needs all three
Var InstalledSize
Var InstalledFileCount
Var InstalledDirCount

; Lataris: an install folder chosen outside the user's own folders (C:\Lataris, D:\Apps\Lataris) would inherit the
; access of the folder above it, which on a drive's root lets every signed-in user change the programs the app runs.
; Outside %LOCALAPPDATA% and the user's profile:
;   - a drive's root, the Windows folder and a Program Files folder are refused;
;   - an existing folder that holds files is refused, and left exactly as it is, unless it is an earlier Lataris
;     installation (its uninstall.exe is there and the registry's InstallLocation names this folder);
;   - a new or empty folder is judged once it exists: it must belong to this user, the Administrators or SYSTEM,
;     it is protected before anything is written into it, and it must then still be empty;
;   - an earlier installation in which anything belongs to another account (TrustedInstaller aside), or that holds
;     a link, is refused and left as it is: uninstall, delete the folder, install again. No owner is ever changed,
;     so an installation made as administrator (owner Administrators) stays updatable;
;   - a folder taken is protected: full control for this user, SYSTEM (S-1-5-18) and the Administrators
;     (S-1-5-32-544) and no entry for anyone else, on the folder and on everything in it; then that is checked, by
;     SID, and the installation stops if anything else is left.
; The work and the check are a PowerShell script the installer writes to its own temporary folder; the user's SID
; comes from whoami.exe; both by their full path. Nothing is copied before this has passed.
Function SecureInstallDir
  Push $R0
  Push $R1
  Push $R2
  Push $R3
  Push $R4
  Push $R5
  Push $R6
  ; Inside the user's own folders: as it is. (StrCmp ignores case, as Windows paths do.)
  StrCpy $R0 "$INSTDIR\"
  StrCpy $R1 "$LOCALAPPDATA\"
  StrLen $R2 $R1
  StrCpy $R3 $R0 $R2
  StrCmp $R3 $R1 secure_done
  StrCpy $R1 "$PROFILE\"
  StrLen $R2 $R1
  StrCpy $R3 $R0 $R2
  StrCmp $R3 $R1 secure_done
  ; The folder without a trailing backslash; never a drive's root, Windows or a Program Files folder.
  StrCpy $R6 $INSTDIR
  StrCpy $R3 $R6 1 -1
  StrCmp $R3 "\" 0 +2
    StrCpy $R6 $R6 -1
  StrCpy $R0 "Lataris is not installed directly in $INSTDIR (a drive, the Windows folder or a Program Files folder). Choose a folder of its own, such as the default one."
  StrLen $R2 $R6
  IntCmp $R2 3 secure_refused secure_refused
  StrCmp $R6 $WINDIR secure_refused
  StrCmp $R6 $PROGRAMFILES secure_refused
  StrCmp $R6 $PROGRAMFILES32 secure_refused
  StrCmp $R6 $PROGRAMFILES64 secure_refused
  ; What is there already: nothing or an empty folder (fresh: judged by the script once it exists), or files.
  StrCpy $R5 "fresh"
  IfFileExists "$R6\*.*" 0 secure_take
  FindFirst $R3 $R4 "$R6\*"
  secure_next_entry:
    StrCmp $R4 "" secure_scanned
    StrCmp $R4 "." secure_skip_entry
    StrCmp $R4 ".." secure_skip_entry
    StrCpy $R5 "full"
    Goto secure_scanned
  secure_skip_entry:
    FindNext $R3 $R4
    Goto secure_next_entry
  secure_scanned:
  FindClose $R3
  StrCmp $R5 "full" 0 secure_take
  ; Files there: only an earlier installation of Lataris is taken.
  StrCpy $R0 "The folder $INSTDIR already holds other files. The installer does not change who may open them, so it does not install there. Choose an empty folder or a new one, such as the default one."
  IfFileExists "$R6\uninstall.exe" 0 secure_refused
  ReadRegStr $R3 SHCTX "${UNINSTKEY}" "InstallLocation"
  StrCmp $R3 '"$R6"' secure_earlier
  StrCmp $R3 '"$R6\"' secure_earlier
  Goto secure_refused
  secure_earlier:
  StrCpy $R5 "earlier"
  secure_take:
  ; This user's SID: `whoami /user /fo csv /nh` prints "name","S-1-5-21-…".
  StrCpy $R0 "The install folder $INSTDIR is outside your user folder, and the installer could not limit who may change it to your account, SYSTEM and the Administrators. Other users of this computer could change the app's programs there. Choose another folder, such as the default one."
  nsExec::ExecToStack '"$SYSDIR\whoami.exe" /user /fo csv /nh'
  Pop $R1
  Pop $R2
  StrCmp $R1 "0" 0 secure_refused
  StrCpy $R3 0
  secure_find_sid:
    StrCpy $R4 $R2 5 $R3
    StrCmp $R4 '"S-1-' secure_sid_start
    StrCmp $R4 "" secure_refused
    IntOp $R3 $R3 + 1
    Goto secure_find_sid
  secure_sid_start:
    IntOp $R3 $R3 + 1
    StrCpy $R2 $R2 "" $R3
    StrCpy $R3 0
  secure_find_end:
    StrCpy $R4 $R2 1 $R3
    StrCmp $R4 '"' secure_sid_end
    StrCmp $R4 "" secure_refused
    IntOp $R3 $R3 + 1
    Goto secure_find_end
  secure_sid_end:
    StrCpy $R2 $R2 $R3
  CreateDirectory "$R6"
  InitPluginsDir
  FileOpen $R4 "$PLUGINSDIR\lataris-folder.ps1" w
  FileWrite $R4 "param([string]$$d, [string]$$sid, [string]$$mode)$\r$\n"
  FileWrite $R4 "# Written by the Lataris installer (installer.nsi, SecureInstallDir): makes an install folder outside the user's$\r$\n"
  FileWrite $R4 "# folders private, then checks it. Exit 0: done and checked; 3: the check failed; 4: a folder another account owns;$\r$\n"
  FileWrite $R4 "# 5: a link; 6: something in an earlier installation another account owns; 7: a new folder that is not empty;$\r$\n"
  FileWrite $R4 "# 2: an error. Nothing is changed before 4, 5 and 6 are ruled out.$\r$\n"
  FileWrite $R4 "$$ErrorActionPreference = 'Stop'$\r$\n"
  FileWrite $R4 "try {$\r$\n"
  FileWrite $R4 "  $$SidType = [Security.Principal.SecurityIdentifier]$\r$\n"
  FileWrite $R4 "  $$me = New-Object Security.Principal.SecurityIdentifier($$sid)$\r$\n"
  FileWrite $R4 "  $$ok = @($$me.Value, 'S-1-5-18', 'S-1-5-32-544')$\r$\n"
  FileWrite $R4 "  # Owners accepted inside: these three, and TrustedInstaller, which owns what Windows itself puts in place.$\r$\n"
  FileWrite $R4 "  $$owners = $$ok + @('S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464')$\r$\n"
  FileWrite $R4 "  $$link = [IO.FileAttributes]::ReparsePoint$\r$\n"
  FileWrite $R4 "  $$root = Get-Item -LiteralPath $$d -Force$\r$\n"
  FileWrite $R4 "  if ($$root.Attributes -band $$link) { exit 5 }$\r$\n"
  FileWrite $R4 "  if ($$ok -notcontains $$root.GetAccessControl('Owner').GetOwner($$SidType).Value) {$\r$\n"
  FileWrite $R4 "    if ($$mode -eq 'fresh') { exit 4 } else { exit 6 }$\r$\n"
  FileWrite $R4 "  }$\r$\n"
  FileWrite $R4 "  if ($$mode -ne 'fresh') {$\r$\n"
  FileWrite $R4 "    # An earlier installation: nothing in it may be a link or another account's.$\r$\n"
  FileWrite $R4 "    foreach ($$i in @(Get-ChildItem -LiteralPath $$d -Recurse -Force)) {$\r$\n"
  FileWrite $R4 "      if ($$i.Attributes -band $$link) { exit 5 }$\r$\n"
  FileWrite $R4 "      if ($$owners -notcontains $$i.GetAccessControl('Owner').GetOwner($$SidType).Value) { exit 6 }$\r$\n"
  FileWrite $R4 "    }$\r$\n"
  FileWrite $R4 "  }$\r$\n"
  FileWrite $R4 "  # The folder, before anything is written into it: protected, these three with full control, nothing else.$\r$\n"
  FileWrite $R4 "  $$a = $$root.GetAccessControl('Access')$\r$\n"
  FileWrite $R4 "  $$a.SetAccessRuleProtection($$true, $$false)$\r$\n"
  FileWrite $R4 "  foreach ($$r in @($$a.GetAccessRules($$true, $$false, $$SidType))) { [void]$$a.RemoveAccessRuleSpecific($$r) }$\r$\n"
  FileWrite $R4 "  foreach ($$s in $$ok) {$\r$\n"
  FileWrite $R4 "    $$who = New-Object Security.Principal.SecurityIdentifier($$s)$\r$\n"
  FileWrite $R4 "    $$a.AddAccessRule((New-Object Security.AccessControl.FileSystemAccessRule($$who, 'FullControl', 'ContainerInherit,ObjectInherit', 'None', 'Allow')))$\r$\n"
  FileWrite $R4 "  }$\r$\n"
  FileWrite $R4 "  $$root.SetAccessControl($$a)$\r$\n"
  FileWrite $R4 "  # A new or empty folder must still be empty: nothing got in before it was protected.$\r$\n"
  FileWrite $R4 "  if ($$mode -eq 'fresh' -and @(Get-ChildItem -LiteralPath $$d -Force).Count -gt 0) { exit 7 }$\r$\n"
  FileWrite $R4 "  # What is in an earlier installation: no entry of its own for anyone else.$\r$\n"
  FileWrite $R4 "  foreach ($$i in @(Get-ChildItem -LiteralPath $$d -Recurse -Force)) {$\r$\n"
  FileWrite $R4 "    $$b = $$i.GetAccessControl('Access')$\r$\n"
  FileWrite $R4 "    $$changed = $$false$\r$\n"
  FileWrite $R4 "    foreach ($$r in @($$b.GetAccessRules($$true, $$false, $$SidType))) {$\r$\n"
  FileWrite $R4 "      if ($$ok -notcontains $$r.IdentityReference.Value) { [void]$$b.RemoveAccessRuleSpecific($$r); $$changed = $$true }$\r$\n"
  FileWrite $R4 "    }$\r$\n"
  FileWrite $R4 "    if ($$changed) { $$i.SetAccessControl($$b) }$\r$\n"
  FileWrite $R4 "  }$\r$\n"
  FileWrite $R4 "  # The check, by SID: the folder protected, and it and everything in it owned by these and open to these only.$\r$\n"
  FileWrite $R4 "  if (-not (Get-Item -LiteralPath $$d -Force).GetAccessControl('Access').AreAccessRulesProtected) { exit 3 }$\r$\n"
  FileWrite $R4 "  foreach ($$i in @(Get-Item -LiteralPath $$d -Force) + @(Get-ChildItem -LiteralPath $$d -Recurse -Force)) {$\r$\n"
  FileWrite $R4 "    $$x = $$i.GetAccessControl('Owner,Access')$\r$\n"
  FileWrite $R4 "    if ($$owners -notcontains $$x.GetOwner($$SidType).Value) { exit 3 }$\r$\n"
  FileWrite $R4 "    foreach ($$r in @($$x.GetAccessRules($$true, $$true, $$SidType))) {$\r$\n"
  FileWrite $R4 "      if ($$r.AccessControlType -eq 'Allow' -and $$ok -notcontains $$r.IdentityReference.Value) { exit 3 }$\r$\n"
  FileWrite $R4 "    }$\r$\n"
  FileWrite $R4 "  }$\r$\n"
  FileWrite $R4 "  exit 0$\r$\n"
  FileWrite $R4 "} catch { exit 2 }$\r$\n"
  FileClose $R4
  DetailPrint "The install folder is outside your user folder: only your account ($R2), SYSTEM and the Administrators may change it"
  nsExec::ExecToLog '"$SYSDIR\WindowsPowerShell\v1.0\powershell.exe" -NoLogo -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$PLUGINSDIR\lataris-folder.ps1" -d "$R6" -sid "$R2" -mode "$R5"'
  Pop $R1
  StrCmp $R1 "0" secure_done
  StrCmp $R1 "4" 0 +2
    StrCpy $R0 "The folder $INSTDIR belongs to another account of this computer, so the installer does not install there. Choose another folder, such as the default one."
  StrCmp $R1 "5" 0 +2
    StrCpy $R0 "The folder $INSTDIR is, or holds, a link to another place, so the installer does not install there. Choose another folder, such as the default one."
  StrCmp $R1 "6" 0 +2
    StrCpy $R0 "The folder $INSTDIR holds files that another account of this computer owns, so the installer changes nothing there. Uninstall Lataris, delete the folder, and install again."
  StrCmp $R1 "7" 0 +2
    StrCpy $R0 "The folder $INSTDIR already holds other files. The installer does not change who may open them, so it does not install there. Choose an empty folder or a new one, such as the default one."
  secure_refused:
    ${If} ${Silent}
      !insertmacro WriteErrorToConsole "$R0"
    ${Else}
      MessageBox MB_ICONSTOP "$R0"
    ${EndIf}
    SetErrorLevel 2
    Pop $R6
    Pop $R5
    Pop $R4
    Pop $R3
    Pop $R2
    Pop $R1
    Pop $R0
    Abort
  secure_done:
  Pop $R6
  Pop $R5
  Pop $R4
  Pop $R3
  Pop $R2
  Pop $R1
  Pop $R0
FunctionEnd

Section Install
  ; Lataris: an install folder outside the user's own folders is refused or made private before it is used.
  Call SecureInstallDir
  SetOutPath $INSTDIR

  !ifmacrodef NSIS_HOOK_PREINSTALL
    !insertmacro NSIS_HOOK_PREINSTALL
  !endif

  !insertmacro CheckIfAppIsRunning "$INSTDIR\${MAINBINARYNAME}.exe" "${PRODUCTNAME}"

  ; Copy main executable
  File "${MAINBINARYSRCPATH}"

  ; Copy resources
  ; Lataris: the folders in a fixed order. The bundler's resources_dirs comes from a HashSet, in a
  ; different order each run, which changed the installer's bytes; resources_ancestors holds the same
  ; folders and their parents, sorted (CreateDirectory makes parents anyway).
  {{#each resources_ancestors}}
    CreateDirectory "$INSTDIR\\{{this}}"
  {{/each}}
  {{#each resources}}
    File /a "/oname={{this.[1]}}" "{{no-escape @key}}"
  {{/each}}

  ; Copy external binaries
  {{#each binaries}}
    File /a "/oname={{this}}" "{{no-escape @key}}"
  {{/each}}

  ; Create file associations
  {{#each file_associations as |association| ~}}
    {{#each association.ext as |ext| ~}}
      {{#with (association-description association.description ext) as |description| ~}}
         !insertmacro APP_ASSOCIATE "{{ext}}" "{{or association.name ext}}" "{{description}}" "$\"$INSTDIR\${MAINBINARYNAME}.exe$\",0" "Open with ${PRODUCTNAME}" "$\"$INSTDIR\${MAINBINARYNAME}.exe$\" $\"%1$\""
      {{/with}}
    {{/each}}
  {{/each}}

  ; Register deep links
  {{#each deep_link_protocols as |protocol| ~}}
    WriteRegStr SHCTX "Software\Classes\\{{protocol}}" "URL Protocol" ""
    WriteRegStr SHCTX "Software\Classes\\{{protocol}}" "" "URL:${BUNDLEID} protocol"
    WriteRegStr SHCTX "Software\Classes\\{{protocol}}\DefaultIcon" "" "$\"$INSTDIR\${MAINBINARYNAME}.exe$\",0"
    WriteRegStr SHCTX "Software\Classes\\{{protocol}}\shell\open\command" "" "$\"$INSTDIR\${MAINBINARYNAME}.exe$\" $\"%1$\""
  {{/each}}

  ; Create uninstaller
  WriteUninstaller "$INSTDIR\uninstall.exe"

  ; Save $INSTDIR in registry for future installations
  WriteRegStr SHCTX "${MANUPRODUCTKEY}" "" $INSTDIR

  !if "${INSTALLMODE}" == "both"
    ; Save install mode to be selected by default for the next installation such as updating
    ; or when uninstalling
    WriteRegStr SHCTX "${UNINSTKEY}" $MultiUser.InstallMode 1
  !endif

  ; Remove old main binary if it doesn't match new main binary name
  ReadRegStr $OldMainBinaryName SHCTX "${UNINSTKEY}" "MainBinaryName"
  ${If} $OldMainBinaryName != ""
  ${AndIf} $OldMainBinaryName != "${MAINBINARYNAME}.exe"
    Delete "$INSTDIR\$OldMainBinaryName"
  ${EndIf}

  ; Save current MAINBINARYNAME for future updates
  WriteRegStr SHCTX "${UNINSTKEY}" "MainBinaryName" "${MAINBINARYNAME}.exe"

  ; Registry information for add/remove programs
  WriteRegStr SHCTX "${UNINSTKEY}" "DisplayName" "${PRODUCTNAME}"
  WriteRegStr SHCTX "${UNINSTKEY}" "DisplayIcon" "$\"$INSTDIR\${MAINBINARYNAME}.exe$\""
  WriteRegStr SHCTX "${UNINSTKEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr SHCTX "${UNINSTKEY}" "Publisher" "${MANUFACTURER}"
  WriteRegStr SHCTX "${UNINSTKEY}" "InstallLocation" "$\"$INSTDIR$\""
  WriteRegStr SHCTX "${UNINSTKEY}" "UninstallString" "$\"$INSTDIR\uninstall.exe$\""
  WriteRegDWORD SHCTX "${UNINSTKEY}" "NoModify" "1"
  WriteRegDWORD SHCTX "${UNINSTKEY}" "NoRepair" "1"

  ${GetSize} "$INSTDIR" "/M=uninstall.exe /S=0K /G=0" $InstalledSize $InstalledFileCount $InstalledDirCount
  IntOp $InstalledSize $InstalledSize + ${ESTIMATEDSIZE}
  IntFmt $InstalledSize "0x%08X" $InstalledSize
  WriteRegDWORD SHCTX "${UNINSTKEY}" "EstimatedSize" "$InstalledSize"

  !if "${HOMEPAGE}" != ""
    WriteRegStr SHCTX "${UNINSTKEY}" "URLInfoAbout" "${HOMEPAGE}"
    WriteRegStr SHCTX "${UNINSTKEY}" "URLUpdateInfo" "${HOMEPAGE}"
    WriteRegStr SHCTX "${UNINSTKEY}" "HelpLink" "${HOMEPAGE}"
  !endif

  ; Create start menu shortcut
  !insertmacro MUI_STARTMENU_WRITE_BEGIN Application
    Call CreateOrUpdateStartMenuShortcut
  !insertmacro MUI_STARTMENU_WRITE_END

  ; Create desktop shortcut for silent and passive installers
  ; because finish page will be skipped
  ${If} $PassiveMode = 1
  ${OrIf} ${Silent}
    Call CreateOrUpdateDesktopShortcut
  ${EndIf}

  !ifmacrodef NSIS_HOOK_POSTINSTALL
    !insertmacro NSIS_HOOK_POSTINSTALL
  !endif

  ; Auto close this page for passive mode
  ${If} $PassiveMode = 1
    SetAutoClose true
  ${EndIf}
SectionEnd

; Arguments passed with the `/ARGS` flag,
; forwarded to the app when it is started by the installer
Var LaunchArgs

Function .onInstSuccess
  ; Check for `/R` flag only in silent and passive installers because
  ; GUI installer has a toggle for the user to (re)start the app
  ${If} $PassiveMode = 1
  ${OrIf} ${Silent}
    ${GetParameters} $InstallerArgs
    ${GetOptions} $InstallerArgs "/R" $LaunchArgs
    ${IfNot} ${Errors}
      ${GetOptions} $InstallerArgs "/ARGS" $LaunchArgs
      nsis_tauri_utils::RunAsUser "$INSTDIR\${MAINBINARYNAME}.exe" "$LaunchArgs"
    ${EndIf}
  ${EndIf}
FunctionEnd

Function un.onInit
  !insertmacro SetContext

  !if "${INSTALLMODE}" == "both"
    !insertmacro MULTIUSER_UNINIT
  !endif

  !insertmacro MUI_UNGETLANGUAGE

  ${un.GetParameters} $InstallerArgs
  ${GetOptions} $InstallerArgs "/P" $PassiveMode
  ${IfNot} ${Errors}
    StrCpy $PassiveMode 1
  ${EndIf}

  ${GetOptions} $InstallerArgs "/UPDATE" $UpdateMode
  ${IfNot} ${Errors}
    StrCpy $UpdateMode 1
  ${EndIf}

  ; Delete app data without user interaction (e.g. in silent or passive mode),
  ; also pre-checks the `Delete app data` check box in interactive mode
  ${GetOptions} $InstallerArgs "/DELETEAPPDATA" $DeleteAppDataCheckboxState
  ${IfNot} ${Errors}
    StrCpy $DeleteAppDataCheckboxState 1
  ${EndIf}
FunctionEnd

{{#if deep_link_protocols}}
; Command a deep link protocol is registered to open,
; used to check whether the protocol belongs to this app
Var DeepLinkCommand
{{/if}}

Section Uninstall

  !ifmacrodef NSIS_HOOK_PREUNINSTALL
    !insertmacro NSIS_HOOK_PREUNINSTALL
  !endif

  !insertmacro CheckIfAppIsRunning "$INSTDIR\${MAINBINARYNAME}.exe" "${PRODUCTNAME}"

  ; Delete the app directory and its content from disk
  ; Copy main executable
  Delete "$INSTDIR\${MAINBINARYNAME}.exe"

  ; Delete resources
  {{#each resources}}
    Delete "$INSTDIR\\{{this.[1]}}"
  {{/each}}

  ; Delete external binaries
  {{#each binaries}}
    Delete "$INSTDIR\\{{this}}"
  {{/each}}

  ; Delete app associations
  {{#each file_associations as |association| ~}}
    {{#each association.ext as |ext| ~}}
      !insertmacro APP_UNASSOCIATE "{{ext}}" "{{or association.name ext}}"
    {{/each}}
  {{/each}}

  ; Delete deep links
  {{#each deep_link_protocols as |protocol| ~}}
    ReadRegStr $DeepLinkCommand SHCTX "Software\Classes\\{{protocol}}\shell\open\command" ""
    ${If} $DeepLinkCommand == "$\"$INSTDIR\${MAINBINARYNAME}.exe$\" $\"%1$\""
      DeleteRegKey SHCTX "Software\Classes\\{{protocol}}"
    ${EndIf}
  {{/each}}


  ; Delete uninstaller
  Delete "$INSTDIR\uninstall.exe"

  ; Lataris: the miner is not installed, the app copies the chosen one here (and a half-copied one is .part)
  Delete "$INSTDIR\bin\ltr-miner.exe"
  Delete "$INSTDIR\bin\ltr-miner.exe.part"

  {{#each resources_ancestors}}
  RMDir /REBOOTOK "$INSTDIR\\{{this}}"
  {{/each}}
  RMDir "$INSTDIR"

  ; Remove shortcuts if not updating
  ${If} $UpdateMode <> 1
    !insertmacro DeleteAppUserModelId

    ; Remove start menu shortcut
    !insertmacro MUI_STARTMENU_GETFOLDER Application $AppStartMenuFolder
    !insertmacro IsShortcutTarget "$SMPROGRAMS\$AppStartMenuFolder\${PRODUCTNAME}.lnk" "$INSTDIR\${MAINBINARYNAME}.exe"
    Pop $ShortcutTargetMatches
    ${If} $ShortcutTargetMatches = 1
      !insertmacro UnpinShortcut "$SMPROGRAMS\$AppStartMenuFolder\${PRODUCTNAME}.lnk"
      Delete "$SMPROGRAMS\$AppStartMenuFolder\${PRODUCTNAME}.lnk"
      RMDir "$SMPROGRAMS\$AppStartMenuFolder"
    ${EndIf}
    !insertmacro IsShortcutTarget "$SMPROGRAMS\${PRODUCTNAME}.lnk" "$INSTDIR\${MAINBINARYNAME}.exe"
    Pop $ShortcutTargetMatches
    ${If} $ShortcutTargetMatches = 1
      !insertmacro UnpinShortcut "$SMPROGRAMS\${PRODUCTNAME}.lnk"
      Delete "$SMPROGRAMS\${PRODUCTNAME}.lnk"
    ${EndIf}

    ; Remove desktop shortcuts
    !insertmacro IsShortcutTarget "$DESKTOP\${PRODUCTNAME}.lnk" "$INSTDIR\${MAINBINARYNAME}.exe"
    Pop $ShortcutTargetMatches
    ${If} $ShortcutTargetMatches = 1
      !insertmacro UnpinShortcut "$DESKTOP\${PRODUCTNAME}.lnk"
      Delete "$DESKTOP\${PRODUCTNAME}.lnk"
    ${EndIf}
  ${EndIf}

  ; Remove registry information for add/remove programs
  !if "${INSTALLMODE}" == "both"
    DeleteRegKey SHCTX "${UNINSTKEY}"
  !else if "${INSTALLMODE}" == "perMachine"
    DeleteRegKey HKLM "${UNINSTKEY}"
  !else
    DeleteRegKey HKCU "${UNINSTKEY}"
  !endif

  ; Removes the Autostart entry for ${PRODUCTNAME} from the HKCU Run key if it exists.
  ; This ensures the program does not launch automatically after uninstallation if it exists.
  ; If it doesn't exist, it does nothing.
  ; We do this when not updating (to preserve the registry value on updates)
  ${If} $UpdateMode <> 1
    DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "${PRODUCTNAME}"
  ${EndIf}

  ; Delete app data if the checkbox is selected
  ; and if not updating
  ${If} $DeleteAppDataCheckboxState = 1
  ${AndIf} $UpdateMode <> 1
    ; Clear the install location $INSTDIR from registry
    DeleteRegKey SHCTX "${MANUPRODUCTKEY}"
    DeleteRegKey /ifempty SHCTX "${MANUKEY}"

    ; Clear the install language from registry
    DeleteRegValue HKCU "${MANUPRODUCTKEY}" "Installer Language"
    DeleteRegKey /ifempty HKCU "${MANUPRODUCTKEY}"
    DeleteRegKey /ifempty HKCU "${MANUKEY}"

    SetShellVarContext current
    RmDir /r "$APPDATA\${BUNDLEID}"
    RmDir /r "$LOCALAPPDATA\${BUNDLEID}"
  ${EndIf}

  !ifmacrodef NSIS_HOOK_POSTUNINSTALL
    !insertmacro NSIS_HOOK_POSTUNINSTALL
  !endif

  ; Auto close if passive mode or updating
  ${If} $PassiveMode = 1
  ${OrIf} $UpdateMode = 1
    SetAutoClose true
  ${EndIf}
SectionEnd

!if "${INSTALLMODE}" == "both"
Function SetMultiUserInstallLocation
  ; MultiUser defaults to the installer's Program Files folder. Use the app's
  ; architecture when a native x64 installer contains a 32-bit application.
  !if "${ARCH}" == "x86"
    ${If} $MultiUser.InstallMode == "AllUsers"
      StrCpy $INSTDIR "$PROGRAMFILES32\${PRODUCTNAME}"
    ${EndIf}
  !endif

  Call RestorePreviousInstallLocation
FunctionEnd
!endif

Function RestorePreviousInstallLocation
  ; Install dir passed with `/D=` takes precedence
  ${If} $CmdLineInstallDir != ""
    StrCpy $INSTDIR $CmdLineInstallDir
    Return
  ${EndIf}

  Call GetPreviousInstallLocation
  StrCmp $PreviousInstallDir "" +2 0
    StrCpy $INSTDIR $PreviousInstallDir
FunctionEnd

Function GetPreviousInstallLocation
  ; The registered uninstaller path does not depend on the publisher, which may
  ; have changed since the previous installation. Strip its surrounding quotes.
  ReadRegStr $PreviousInstallDir SHCTX "${UNINSTKEY}" "UninstallString"
  StrCpy $PreviousInstallDir $PreviousInstallDir -1 1
  ${GetParent} $PreviousInstallDir $PreviousInstallDir
FunctionEnd

Function Skip
  Abort
FunctionEnd

Function SkipIfPassive
  ${IfThen} $PassiveMode = 1  ${|} Abort ${|}
FunctionEnd
Function un.SkipIfPassive
  ${IfThen} $PassiveMode = 1  ${|} Abort ${|}
FunctionEnd

; The Windows Restart Manager macros that the Tauri CLI's process.nsh uses (CheckIfAppIsRunning: is the app
; running, may it be closed before files are replaced). NSIS ships them as Include\Win\RestartManager.nsh from
; version 3.09; the pinned build image has Debian 12's NSIS 3.08, so installer.nsi includes this file instead,
; on every NSIS version, and the installer behaves the same wherever it is built.
;
; RSTRTMGR.dll is part of Windows since Vista. Each macro leaves the registers as it found them, except
; RestartManager_RegisterFile, which returns the error code in $0 as process.nsh expects.

!ifndef LATARIS_RESTARTMANAGER_NSH
!define LATARIS_RESTARTMANAGER_NSH

!define /ifndef RmForceShutdown 0x1
!define /ifndef RmShutdownOnlyRegistered 0x10
!define /ifndef RmRebootReasonNone 0x0
!define /ifndef RmRebootReasonPermissionDenied 0x1

; RestartManager_StartSession OUTVAR: a new session's handle in OUTVAR, or "" when none could be started.
; DWORD RmStartSession(DWORD *pSessionHandle, DWORD dwSessionFlags, WCHAR strSessionKey[CCH_RM_SESSION_KEY + 1])
!macro RestartManager_StartSession outvar
  Push $0
  Push $1
  Push $2
  StrCpy $1 ""
  System::Call 'RSTRTMGR::RmStartSession(*i .r1, i 0, w .r2) i .r0'
  StrCmp $0 "0" +2 0
    StrCpy $1 ""
  StrCpy $0 $1
  Pop $2
  Pop $1
  Exch $0
  Pop ${outvar}
!macroend

; RestartManager_RegisterFile SESSION PATH: registers one file with the session; the error code in $0 (0: done).
; DWORD RmRegisterResources(DWORD dwSessionHandle, UINT nFiles, LPCWSTR rgsFileNames[], UINT nApplications,
;                           RM_UNIQUE_PROCESS rgApplications[], UINT nServices, LPCWSTR rgsServiceNames[])
!macro RestartManager_RegisterFile session path
  System::Call 'RSTRTMGR::RmRegisterResources(i ${session}, i 1, *w "${path}", i 0, p 0, i 0, p 0) i .r0'
!macroend

; RestartManager_EndSession SESSION: ends the session.
; DWORD RmEndSession(DWORD dwSessionHandle)
!macro RestartManager_EndSession session
  Push $0
  System::Call 'RSTRTMGR::RmEndSession(i ${session}) i .r0'
  Pop $0
!macroend

!endif

!macro NSIS_HOOK_PREINSTALL
  ; Check 64-bit HKLM Uninstall registry for an existing WiX MSI installation
  SetRegView 64
  EnumRegKey $0 HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall" 0
  StrCpy $1 0
  loop_msi_check:
    EnumRegKey $0 HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall" $1
    StrCmp $0 "" done_msi_check
    ReadRegStr $2 HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\$0" "DisplayName"
    StrCmp $2 "Konkan Archiver" 0 next_msi_key
      ReadRegDWORD $3 HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\$0" "WindowsInstaller"
      IntCmp $3 1 found_msi_conflict
    next_msi_key:
      IntOp $1 $1 + 1
      Goto loop_msi_check

  found_msi_conflict:
    MessageBox MB_OK|MB_ICONSTOP "Konkan Archiver is already installed via the Windows Installer (.msi) package.$\r$\n$\r$\nPlease uninstall the existing version from Windows Settings -> Apps -> Installed apps before running this .exe setup."
    Abort

  done_msi_check:
!macroend

!macro NSIS_HOOK_POSTINSTALL
  ; Override the DefaultIcon for the exact ProgIDs registered by Tauri
  WriteRegStr SHCTX "Software\Classes\RAR Archive\DefaultIcon" "" "$INSTDIR\icons\archive.ico,0"
  WriteRegStr SHCTX "Software\Classes\WIM Archive\DefaultIcon" "" "$INSTDIR\icons\archive.ico,0"
  WriteRegStr SHCTX "Software\Classes\7-Zip Archive\DefaultIcon" "" "$INSTDIR\icons\archive.ico,0"
  WriteRegStr SHCTX "Software\Classes\ZIP Archive\DefaultIcon" "" "$INSTDIR\icons\archive.ico,0"
  WriteRegStr SHCTX "Software\Classes\ISO Disc Image\DefaultIcon" "" "$INSTDIR\icons\archive.ico,0"
  WriteRegStr SHCTX "Software\Classes\Zstandard Tar Archive\DefaultIcon" "" "$INSTDIR\icons\archive.ico,0"
  WriteRegStr SHCTX "Software\Classes\TAR Archive\DefaultIcon" "" "$INSTDIR\icons\archive.ico,0"
  WriteRegStr SHCTX "Software\Classes\Zstandard File\DefaultIcon" "" "$INSTDIR\icons\archive.ico,0"
  WriteRegStr SHCTX "Software\Classes\Gzip Tar Archive\DefaultIcon" "" "$INSTDIR\icons\archive.ico,0"
  WriteRegStr SHCTX "Software\Classes\Gzip File\DefaultIcon" "" "$INSTDIR\icons\archive.ico,0"
  WriteRegStr SHCTX "Software\Classes\Bzip2 Tar Archive\DefaultIcon" "" "$INSTDIR\icons\archive.ico,0"
  WriteRegStr SHCTX "Software\Classes\Bzip2 File\DefaultIcon" "" "$INSTDIR\icons\archive.ico,0"
  WriteRegStr SHCTX "Software\Classes\XZ Tar Archive\DefaultIcon" "" "$INSTDIR\icons\archive.ico,0"
  WriteRegStr SHCTX "Software\Classes\XZ File\DefaultIcon" "" "$INSTDIR\icons\archive.ico,0"

  ; --------------------------------------------------------------------------
  ; Windows Explorer Cascading Context Menu — Files (*)
  ; --------------------------------------------------------------------------
  WriteRegStr SHCTX "Software\Classes\*\shell\KonkanArchiver" "MUIVerb" "Konkan Archiver"
  WriteRegStr SHCTX "Software\Classes\*\shell\KonkanArchiver" "Icon" "$INSTDIR\${MAINBINARYNAME}.exe,0"
  WriteRegStr SHCTX "Software\Classes\*\shell\KonkanArchiver" "SubCommands" ""

  ; Open Archive (archives only)
  WriteRegStr SHCTX "Software\Classes\*\shell\KonkanArchiver\shell\01_Open" "MUIVerb" "Open Archive"
  WriteRegStr SHCTX "Software\Classes\*\shell\KonkanArchiver\shell\01_Open" "Icon" "$INSTDIR\${MAINBINARYNAME}.exe,0"
  WriteRegStr SHCTX "Software\Classes\*\shell\KonkanArchiver\shell\01_Open" "AppliesTo" "System.FileExtension:=.wim OR System.FileExtension:=.rar OR System.FileExtension:=.zip OR System.FileExtension:=.7z OR System.FileExtension:=.tar OR System.FileExtension:=.zst OR System.FileExtension:=.tzst OR System.FileExtension:=.iso OR System.FileExtension:=.gz OR System.FileExtension:=.tgz OR System.FileExtension:=.bz2 OR System.FileExtension:=.tbz2 OR System.FileExtension:=.xz OR System.FileExtension:=.txz"
  WriteRegStr SHCTX "Software\Classes\*\shell\KonkanArchiver\shell\01_Open\command" "" '"$INSTDIR\${MAINBINARYNAME}.exe" "%1"'

  ; Extract Here (archives only)
  WriteRegStr SHCTX "Software\Classes\*\shell\KonkanArchiver\shell\02_ExtractHere" "MUIVerb" "Extract Here"
  WriteRegStr SHCTX "Software\Classes\*\shell\KonkanArchiver\shell\02_ExtractHere" "Icon" "$INSTDIR\icons\archive.ico,0"
  WriteRegStr SHCTX "Software\Classes\*\shell\KonkanArchiver\shell\02_ExtractHere" "AppliesTo" "System.FileExtension:=.wim OR System.FileExtension:=.rar OR System.FileExtension:=.zip OR System.FileExtension:=.7z OR System.FileExtension:=.tar OR System.FileExtension:=.zst OR System.FileExtension:=.tzst OR System.FileExtension:=.iso OR System.FileExtension:=.gz OR System.FileExtension:=.tgz OR System.FileExtension:=.bz2 OR System.FileExtension:=.tbz2 OR System.FileExtension:=.xz OR System.FileExtension:=.txz"
  WriteRegStr SHCTX "Software\Classes\*\shell\KonkanArchiver\shell\02_ExtractHere\command" "" '"$INSTDIR\${MAINBINARYNAME}.exe" --extract-here "%1"'

  ; Extract to Folder (archives only)
  WriteRegStr SHCTX "Software\Classes\*\shell\KonkanArchiver\shell\03_ExtractToFolder" "MUIVerb" "Extract to Folder"
  WriteRegStr SHCTX "Software\Classes\*\shell\KonkanArchiver\shell\03_ExtractToFolder" "Icon" "$INSTDIR\icons\archive.ico,0"
  WriteRegStr SHCTX "Software\Classes\*\shell\KonkanArchiver\shell\03_ExtractToFolder" "AppliesTo" "System.FileExtension:=.wim OR System.FileExtension:=.rar OR System.FileExtension:=.zip OR System.FileExtension:=.7z OR System.FileExtension:=.tar OR System.FileExtension:=.zst OR System.FileExtension:=.tzst OR System.FileExtension:=.iso OR System.FileExtension:=.gz OR System.FileExtension:=.tgz OR System.FileExtension:=.bz2 OR System.FileExtension:=.tbz2 OR System.FileExtension:=.xz OR System.FileExtension:=.txz"
  WriteRegStr SHCTX "Software\Classes\*\shell\KonkanArchiver\shell\03_ExtractToFolder\command" "" '"$INSTDIR\${MAINBINARYNAME}.exe" --extract-to-folder "%1"'

  ; Compress to .zip (all files)
  WriteRegStr SHCTX "Software\Classes\*\shell\KonkanArchiver\shell\04_CompressZip" "MUIVerb" "Compress to .zip"
  WriteRegStr SHCTX "Software\Classes\*\shell\KonkanArchiver\shell\04_CompressZip" "Icon" "$INSTDIR\icons\archive.ico,0"
  WriteRegStr SHCTX "Software\Classes\*\shell\KonkanArchiver\shell\04_CompressZip\command" "" '"$INSTDIR\${MAINBINARYNAME}.exe" --compress-zip "%1"'

  ; Compress to .7z (all files)
  WriteRegStr SHCTX "Software\Classes\*\shell\KonkanArchiver\shell\05_Compress7z" "MUIVerb" "Compress to .7z"
  WriteRegStr SHCTX "Software\Classes\*\shell\KonkanArchiver\shell\05_Compress7z" "Icon" "$INSTDIR\icons\archive.ico,0"
  WriteRegStr SHCTX "Software\Classes\*\shell\KonkanArchiver\shell\05_Compress7z\command" "" '"$INSTDIR\${MAINBINARYNAME}.exe" --compress-7z "%1"'

  ; --------------------------------------------------------------------------
  ; Windows Explorer Cascading Context Menu — Folders (Directory)
  ; --------------------------------------------------------------------------
  WriteRegStr SHCTX "Software\Classes\Directory\shell\KonkanArchiver" "MUIVerb" "Konkan Archiver"
  WriteRegStr SHCTX "Software\Classes\Directory\shell\KonkanArchiver" "Icon" "$INSTDIR\${MAINBINARYNAME}.exe,0"
  WriteRegStr SHCTX "Software\Classes\Directory\shell\KonkanArchiver" "SubCommands" ""

  WriteRegStr SHCTX "Software\Classes\Directory\shell\KonkanArchiver\shell\01_CompressZip" "MUIVerb" "Compress to .zip"
  WriteRegStr SHCTX "Software\Classes\Directory\shell\KonkanArchiver\shell\01_CompressZip" "Icon" "$INSTDIR\icons\archive.ico,0"
  WriteRegStr SHCTX "Software\Classes\Directory\shell\KonkanArchiver\shell\01_CompressZip\command" "" '"$INSTDIR\${MAINBINARYNAME}.exe" --compress-zip "%1"'

  WriteRegStr SHCTX "Software\Classes\Directory\shell\KonkanArchiver\shell\02_Compress7z" "MUIVerb" "Compress to .7z"
  WriteRegStr SHCTX "Software\Classes\Directory\shell\KonkanArchiver\shell\02_Compress7z" "Icon" "$INSTDIR\icons\archive.ico,0"
  WriteRegStr SHCTX "Software\Classes\Directory\shell\KonkanArchiver\shell\02_Compress7z\command" "" '"$INSTDIR\${MAINBINARYNAME}.exe" --compress-7z "%1"'
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  ; Clean up Explorer context menu entries on uninstall
  DeleteRegKey SHCTX "Software\Classes\*\shell\KonkanArchiver"
  DeleteRegKey SHCTX "Software\Classes\Directory\shell\KonkanArchiver"
!macroend

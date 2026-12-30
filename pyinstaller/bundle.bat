pyinstaller ^
    --collect-submodules radicale ^
    --collect-submodules etesync_dav ^
    --additional-hooks-dir .\hooks ^
    --onefile ^
    --windowed ^
    --icon .\ic_launcher.ico ^
    ..\scripts\etesync-dav

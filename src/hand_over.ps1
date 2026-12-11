# 换文件：等 Bolume 退出后把 Bolume.new.exe 顶上去，再拉起新的。
#
# 运行中的 exe 改不了自己（Windows 的硬限制），所以这段得由我们退出之后再跑。
# 下面这些占位符由 src/update.rs 换成单引号包起来的字面量路径：
#
#   OLD      当前 exe
#   NEW      已经落盘的新 exe
#   BAK      旧 exe 的备份（OLD + .bak）
#   BAKNAME  备份文件名（不带目录，-Rename 只认名字）
#   LEAF     原文件名
#   DIR      程序目录（给 Start-Process 当工作目录）
#
# 换失败一定要把备份改回去：宁可还是旧版，也不能留下一个没有 exe 的目录。
$ErrorActionPreference = 'SilentlyContinue'
Start-Sleep -Milliseconds 800

for ($i = 0; $i -lt 40; $i++) {
    if (-not (Test-Path -LiteralPath @@OLD@@)) { break }

    Remove-Item -LiteralPath @@BAK@@ -Force
    Rename-Item -LiteralPath @@OLD@@ -NewName @@BAKNAME@@ -Force
    # 改名没成：exe 还被占着，等等再试。
    if (Test-Path -LiteralPath @@OLD@@) {
        Start-Sleep -Milliseconds 250
        continue
    }

    Move-Item -LiteralPath @@NEW@@ -Destination @@OLD@@ -Force
    if (Test-Path -LiteralPath @@OLD@@) { break }

    Rename-Item -LiteralPath @@BAK@@ -NewName @@LEAF@@ -Force
    Start-Sleep -Milliseconds 250
}

# 只剩到这一步才敢拉起：文件不在的话 Start-Process 会静默失败，
# 那就真成了「更新完程序没了」。
if (Test-Path -LiteralPath @@OLD@@) {
    Start-Process -FilePath @@OLD@@ -WorkingDirectory @@DIR@@
}

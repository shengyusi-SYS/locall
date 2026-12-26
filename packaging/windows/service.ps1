param(
  [ValidateSet('Install', 'Uninstall', 'Start', 'Stop', 'Enable', 'Disable', 'Status', 'StartNode', 'StopNode', 'RegisterBoot', 'UnregisterBoot', 'BootStatus')]
  [string]$Action = 'Status',
  [string]$DataDir,
  [string]$Config,
  [string]$Account,
  [string]$Executable,
  [string]$WebDir
)
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
$exe = if ($Executable) { $Executable } else { [IO.Path]::Combine([IO.Path]::GetDirectoryName($PSScriptRoot), 'locall.exe') }
$identity = [System.Security.Principal.WindowsIdentity]::GetCurrent()
$sid = $identity.User.Value
$bootTask = 'Locall-' + $sid
if ($env:LOCALL_UNIT_NAME -and $env:LOCALL_UNIT_NAME -ne 'locall') { $bootTask += '-' + $env:LOCALL_UNIT_NAME }
$globalArgs = @()
if ($DataDir) { $globalArgs += @('--data-dir', $DataDir) }
if ($Config) { $globalArgs += @('--config', $Config) }

function Register-NodeTask([bool]$AtLogon) {
    $runArgs = @($globalArgs) + @('run', '--desktop')
    if ($WebDir) { $runArgs += @('--web-dir', $WebDir) }
    $taskExe = $exe
    # The host passes native paths such as \\?\C:\...
    $launcher = [IO.Path]::Combine([IO.Path]::GetDirectoryName($exe), 'windows\locall-launch.exe')
    if ([IO.File]::Exists($launcher)) {
      $taskExe = $launcher
      if ($DataDir) { $runArgs = @('--log-file', [IO.Path]::Combine($DataDir, 'launcher.log')) + $runArgs }
      $runArgs = @('--hosted') + $runArgs
    }
    $quoted = ($runArgs | ForEach-Object {
      $escaped = [regex]::Replace($_, '(\\*)"', '$1$1\"')
      '"' + [regex]::Replace($escaped, '(\\+)$', '$1$1') + '"'
    }) -join ' '
    $scheduler = New-Object -ComObject Schedule.Service
    $scheduler.Connect()
    $task = $scheduler.NewTask(0)
    $interactiveToken = 3
    $task.Principal.UserId = $identity.Name
    $task.Principal.LogonType = $interactiveToken
    $task.Settings.RestartInterval = 'PT1M'
    $task.Settings.RestartCount = 3
    $task.Settings.ExecutionTimeLimit = 'PT0S'
    $task.Settings.DisallowStartIfOnBatteries = $false
    $task.Settings.StopIfGoingOnBatteries = $false
    $action = $task.Actions.Create(0) # TASK_ACTION_EXEC
    $action.Path = $taskExe
    $action.Arguments = $quoted
    if ($AtLogon) {
      $trigger = $task.Triggers.Create(9) # TASK_TRIGGER_LOGON
      $trigger.UserId = $identity.Name
    }
    # The limited task token must be able to update its own logon trigger.
    $permissions = "D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;$sid)"
    $createOrUpdate = 6
    $scheduler.GetFolder('\').RegisterTaskDefinition(
        $bootTask, $task, $createOrUpdate, $identity.Name, $null, $interactiveToken, $permissions
    ) | Out-Null
}

switch ($Action) {
  StartNode {
    $existing = Get-ScheduledTask -TaskName $bootTask -ErrorAction SilentlyContinue
    Register-NodeTask ($existing -and $existing.Triggers.Count -gt 0 -and $existing.State -ne 'Disabled')
    Start-ScheduledTask -TaskName $bootTask
  }
  StopNode {
    $task = Get-ScheduledTask -TaskName $bootTask -ErrorAction SilentlyContinue
    if ($task -and $task.State -in @('Queued', 'Running')) { Stop-ScheduledTask -TaskName $bootTask }
  }
  RegisterBoot { Register-NodeTask $true }
  UnregisterBoot {
    if (Get-ScheduledTask -TaskName $bootTask -ErrorAction SilentlyContinue) { Register-NodeTask $false }
  }
  BootStatus {
    $task = Get-ScheduledTask -TaskName $bootTask -ErrorAction SilentlyContinue
    if (-not $task -or $task.State -eq 'Disabled' -or $task.Triggers.Count -eq 0) { exit 1 }
  }
  Install {
    if (-not $Account) { throw 'Supply -Account DOMAIN\user, using the account that ran locall init.' }
    & $exe @globalArgs windows-service install --account $Account
    if ($LASTEXITCODE -ne 0) { throw 'Service registration failed.' }
  }
  Uninstall {
    Stop-Service -Name locall
    & $exe windows-service uninstall
    if ($LASTEXITCODE -ne 0) { throw 'Service removal failed.' }
  }
  Start { Start-Service -Name locall }
  Stop { Stop-Service -Name locall }
  Enable { Set-Service -Name locall -StartupType Automatic }
  Disable { Set-Service -Name locall -StartupType Manual }
  Status { Get-Service -Name locall }
}

# Shared by profiles_test.dart and profile.rs. Only the test creates Local.
# Read just the DACL. No account names or translations, even in diagnostics.
$ErrorActionPreference = 'Stop'
$access = [Security.AccessControl.AccessControlSections]::Access
$local = $env:LALIA_TEST_LOCAL
if (!$local) { throw 'Missing disposable local folder' }

$user = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value

function Private($acl, $folder) {
    $expected = @($user, 'S-1-5-18', 'S-1-5-32-544')
    $flags = [Security.AccessControl.InheritanceFlags]::None
    if ($folder) { $flags = [Security.AccessControl.InheritanceFlags]'ContainerInherit, ObjectInherit' }
    foreach ($rule in $acl.GetAccessRules($true, $true, [Security.Principal.SecurityIdentifier])) {
        $id = $rule.IdentityReference.Value
        if ($rule.IsInherited -eq $acl.AreAccessRulesProtected -or $id -notin $expected -or
            $rule.AccessControlType -ne 'Allow' -or $rule.FileSystemRights -ne 'FullControl' -or
            $rule.InheritanceFlags -ne $flags -or $rule.PropagationFlags -ne 'None') {
            return $false
        }
        $expected = @($expected -ne $id)
    }
    return $expected.Count -eq 0
}

if ($env:LALIA_TEST_ENTRIES -eq 'create') {
    # Everyone can read the synthetic parent and ordinary children.
    $acl = [Security.AccessControl.DirectorySecurity]::new()
    $acl.SetSecurityDescriptorSddlForm("D:PAI(A;OICI;FA;;;$user)(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FR;;;WD)", $access)
    if (Private $acl $true) { throw 'Accepted a shared folder' }
    if (Test-Path -LiteralPath $local) { throw 'Local already exists' }
    [void][IO.Directory]::CreateDirectory($local, $acl)
} elseif ($env:LALIA_TEST_ENTRIES -match '^block:(blocked-[ab])$') {
    $blocked = Get-Item -LiteralPath (Join-Path $local "lalia-profiles/$($Matches[1])")
    if ($blocked.PSIsContainer -or $blocked.Length -ne 0 -or $blocked.LinkType) {
        throw 'Expected an empty, ordinary test file'
    }
    function OpenForRules {
        # The managed setter can also need to read the existing DACL.
        # Both ACLs grant READ_CONTROL; only the first grants WRITE_DAC.
        $rights = [Security.AccessControl.FileSystemRights]'ReadAttributes, ReadPermissions, ChangePermissions'
        return [IO.FileStream]::new($blocked.FullName, [IO.FileMode]::Open,
            $rights, [IO.FileShare]::ReadWrite, 4096, [IO.FileOptions]::None)
    }
    # An explicit OWNER RIGHTS grant replaces the owner's implicit
    # READ_CONTROL and WRITE_DAC. Keep read, write and DELETE for cleanup.
    $acl = [Security.AccessControl.FileSecurity]::new()
    $acl.SetSecurityDescriptorSddlForm("D:P(A;;RC;;;S-1-3-4)(A;;FRFWSD;;;$user)", $access)
    $file = OpenForRules
    try { $file.SetAccessControl($acl) } finally { $file.Dispose() }

    # Check the file remains readable. Like repair_child, request WRITE_DAC
    # on a fresh handle. Only refusal to open that handle proves the block.
    [void]$blocked.GetAccessControl($access)
    $refused = $false
    try {
        $again = OpenForRules
    } catch [UnauthorizedAccessException] {
        if ($_.Exception.GetBaseException().HResult -ne 0x80070005) { throw }
        $refused = $true
    }
    if (!$refused) {
        $again.Dispose()
        throw 'The blocked file still grants permission to change its access rules'
    }
} else {
    if (!$env:LALIA_TEST_ENTRIES) { throw 'No access rules checked' }
    foreach ($name in $env:LALIA_TEST_ENTRIES.Split(';')) {
        $item = Get-Item -LiteralPath (Join-Path $local ($name -replace '^shared:', '')) -Force
        $acl = $item.GetAccessControl($access)
        if ($name.StartsWith('shared:')) {
            $read = $acl.GetAccessRules($false, $true, [Security.Principal.SecurityIdentifier]) |
                Where-Object { $_.IdentityReference.Value -eq 'S-1-1-0' -and
                    $_.AccessControlType -eq 'Allow' -and ($_.FileSystemRights -band 1) }
            if (!$read) { throw "Removed an expected inherited read grant on $name" }
        } elseif (($name -eq 'lalia-profiles' -and !$acl.AreAccessRulesProtected) -or
                  !(Private $acl $item.PSIsContainer)) {
            throw ('Unexpected access rules on ' + $name)
        }
    }
}

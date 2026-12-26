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
    # Deny WRITE_DAC even to the owner; leave deletion and normal use alone.
    $blocked = Get-Item -LiteralPath (Join-Path $local "lalia-profiles/$($Matches[1])")
    $acl = $blocked.GetAccessControl($access)
    $acl.SetSecurityDescriptorSddlForm("D:P(D;;WD;;;OW)(D;;WD;;;$user)(A;;FA;;;$user)", $access)
    $blocked.SetAccessControl($acl)
    # Check the refusal itself. A successful second write would mean the
    # fixture let this account repair the file, so no warning was due.
    $again = $blocked.GetAccessControl($access)
    $again.SetSecurityDescriptorSddlForm($acl.GetSecurityDescriptorSddlForm($access), $access)
    try {
        $blocked.SetAccessControl($again)
    } catch [UnauthorizedAccessException] {
        return
    }
    throw 'The blocked file allowed a second change of its access rules'
} else {
    if (!$env:LALIA_TEST_ENTRIES) { throw 'No access rules checked' }
    foreach ($name in $env:LALIA_TEST_ENTRIES.Split(';')) {
        $item = Get-Item -LiteralPath (Join-Path $local ($name -replace '^shared:', '')) -Force
        $acl = $item.GetAccessControl($access)
        if ($name.StartsWith('shared:')) {
            $read = $acl.GetAccessRules($false, $true, [Security.Principal.SecurityIdentifier]) |
                Where-Object { $_.IdentityReference.Value -eq 'S-1-1-0' -and
                    $_.AccessControlType -eq 'Allow' -and ($_.FileSystemRights -band 1) }
            if (!$read) { throw 'Removed an expected inherited read grant' }
        } elseif (($name -eq 'lalia-profiles' -and !$acl.AreAccessRulesProtected) -or
                  !(Private $acl $item.PSIsContainer)) {
            throw ('Unexpected access rules on ' + $name)
        }
    }
}

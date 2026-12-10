// https://learn.microsoft.com/en-us/windows/win32/services/installing-a-service

#include "pch.h"

#include <iostream>
#include <Windows.h>
#include <strsafe.h>

DWORD ConfigureInstalledServiceW(LPCWSTR serviceName, LPCWSTR displayName, LPCWSTR binaryPath,
                                 bool freshInstall, bool keepDisabled)
{
    SC_HANDLE manager = OpenSCManagerW(nullptr, nullptr, SC_MANAGER_CONNECT | SC_MANAGER_CREATE_SERVICE);
    if (!manager) {
        return GetLastError();
    }

    constexpr DWORD access = SERVICE_START | SERVICE_CHANGE_CONFIG | SERVICE_QUERY_STATUS;
    SC_HANDLE service = CreateServiceW(manager, serviceName, displayName, access | DELETE,
        SERVICE_WIN32_OWN_PROCESS, keepDisabled ? SERVICE_DISABLED : SERVICE_AUTO_START, SERVICE_ERROR_NORMAL,
        binaryPath, nullptr, nullptr, nullptr, nullptr, nullptr);
    const bool created = service != nullptr;
    DWORD error = created ? ERROR_SUCCESS : GetLastError();
    if (error == ERROR_SERVICE_EXISTS) {
        service = OpenServiceW(manager, serviceName, access);
        error = service ? ERROR_SUCCESS : GetLastError();
    }
    CloseServiceHandle(manager);
    if (!service) {
        return error;
    }

    SC_ACTION actions[] = {{SC_ACTION_RESTART, 5000}, {SC_ACTION_RESTART, 15000},
                           {SC_ACTION_RESTART, 60000}};
    SERVICE_FAILURE_ACTIONSW recovery{86400, nullptr, nullptr, ARRAYSIZE(actions), actions};
    if (!ChangeServiceConfig2W(service, SERVICE_CONFIG_FAILURE_ACTIONS, &recovery)) {
        error = GetLastError();
    } else if (!keepDisabled) {
        LPCWSTR startArgs[] = {L"--enable-installed-service"};
        if (!StartServiceW(service, freshInstall ? ARRAYSIZE(startArgs) : 0,
                           freshInstall ? startArgs : nullptr)) {
            error = GetLastError();
            if (error == ERROR_SERVICE_ALREADY_RUNNING) {
                error = ERROR_SUCCESS;
            }
        }
        const ULONGLONG started = GetTickCount64();
        while (error == ERROR_SUCCESS) {
            SERVICE_STATUS status{};
            if (!QueryServiceStatus(service, &status)) {
                error = GetLastError();
                break;
            }
            if (status.dwCurrentState == SERVICE_RUNNING) {
                break;
            }
            if (status.dwCurrentState != SERVICE_START_PENDING) {
                error = status.dwWin32ExitCode == ERROR_SUCCESS
                    ? ERROR_SERVICE_NOT_ACTIVE : status.dwWin32ExitCode;
                break;
            }
            if (GetTickCount64() - started >= 30000) {
                error = ERROR_TIMEOUT;
                break;
            }
            Sleep(100);
        }
    }
    if (error != ERROR_SUCCESS && created && !DeleteService(service)) {
        WcaLog(LOGMSG_STANDARD, "Failed to remove incomplete service registration: %lu", GetLastError());
    }
    CloseServiceHandle(service);
    return error;
}

bool MyDeleteServiceW(LPCWSTR serviceName)
{
    SC_HANDLE hSCManager = OpenSCManagerW(NULL, NULL, SC_MANAGER_CONNECT);
    if (hSCManager == NULL) {
        WcaLog(LOGMSG_STANDARD, "Failed to open Service Control Manager, error: 0x%02X", GetLastError());
        return false;
    }

    SC_HANDLE hService = OpenServiceW(hSCManager, serviceName, SERVICE_STOP | DELETE);
    if (hService == NULL) {
        WcaLog(LOGMSG_STANDARD, "Failed to open service: %ls, error: 0x%02X", serviceName, GetLastError());
        CloseServiceHandle(hSCManager);
        return false;
    }

    SERVICE_STATUS serviceStatus;
    if (ControlService(hService, SERVICE_CONTROL_STOP, &serviceStatus)) {
        WcaLog(LOGMSG_STANDARD, "Stopping service: %ls", serviceName);
    }

    bool success = DeleteService(hService);
    if (!success) {
        WcaLog(LOGMSG_STANDARD, "Failed to delete service: %ls, error: 0x%02X", serviceName, GetLastError());
    }

    CloseServiceHandle(hService);
    CloseServiceHandle(hSCManager);

    return success;
}

bool MyStopServiceW(LPCWSTR serviceName)
{
    SC_HANDLE hSCManager = OpenSCManagerW(NULL, NULL, SC_MANAGER_CONNECT);
    if (hSCManager == NULL) {
        WcaLog(LOGMSG_STANDARD, "Failed to open Service Control Manager");
        return false;
    }

    SC_HANDLE hService = OpenServiceW(hSCManager, serviceName, SERVICE_STOP);
    if (hService == NULL) {
        WcaLog(LOGMSG_STANDARD, "Failed to open service: %ls", serviceName);
        CloseServiceHandle(hSCManager);
        return false;
    }

    SERVICE_STATUS serviceStatus;
    if (!ControlService(hService, SERVICE_CONTROL_STOP, &serviceStatus)) {
        WcaLog(LOGMSG_STANDARD, "Failed to stop service: %ls", serviceName);
        CloseServiceHandle(hService);
        CloseServiceHandle(hSCManager);
        return false;
    }

    CloseServiceHandle(hService);
    CloseServiceHandle(hSCManager);

    return true;
}

bool QueryServiceStatusExW(LPCWSTR serviceName, SERVICE_STATUS_PROCESS* status)
{
    SC_HANDLE hSCManager = OpenSCManagerW(NULL, NULL, SC_MANAGER_CONNECT);
    if (hSCManager == NULL) {
        WcaLog(LOGMSG_STANDARD, "Failed to open Service Control Manager");
        return false;
    }

    SC_HANDLE hService = OpenServiceW(hSCManager, serviceName, SERVICE_QUERY_STATUS);
    if (hService == NULL) {
        WcaLog(LOGMSG_STANDARD, "Failed to open service: %ls", serviceName);
        CloseServiceHandle(hSCManager);
        return false;
    }

    DWORD bytesNeeded;
    BOOL success = QueryServiceStatusEx(hService, SC_STATUS_PROCESS_INFO, reinterpret_cast<LPBYTE>(status), sizeof(*status), &bytesNeeded);
    if (!success) {
        WcaLog(LOGMSG_STANDARD, "Failed to query service: %ls", serviceName);
    }

    CloseServiceHandle(hService);
    CloseServiceHandle(hSCManager);

    return success;
}

bool IsServiceRunningW(LPCWSTR serviceName)
{
    SERVICE_STATUS_PROCESS serviceStatus{};
    return QueryServiceStatusExW(serviceName, &serviceStatus) &&
        serviceStatus.dwCurrentState == SERVICE_RUNNING;
}

bool IsServiceDisabledW(LPCWSTR serviceName)
{
    SC_HANDLE manager = OpenSCManagerW(nullptr, nullptr, SC_MANAGER_CONNECT);
    if (!manager) {
        return false;
    }
    SC_HANDLE service = OpenServiceW(manager, serviceName, SERVICE_QUERY_CONFIG);
    CloseServiceHandle(manager);
    if (!service) {
        return false;
    }
    alignas(QUERY_SERVICE_CONFIGW) BYTE buffer[8192];
    auto* config = reinterpret_cast<QUERY_SERVICE_CONFIGW*>(buffer);
    DWORD size = 0;
    const bool disabled = QueryServiceConfigW(service, config, sizeof(buffer), &size) &&
        config->dwStartType == SERVICE_DISABLED;
    CloseServiceHandle(service);
    return disabled;
}

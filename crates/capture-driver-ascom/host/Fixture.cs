// Test binary only. No COM registration or external device is required.
using System;
using System.Threading;
using System.Windows.Forms;

sealed class Fixture
{
    static int ThreadId;
    readonly string Id;
    DateTime End;
    bool Exposing;
    double Seconds;
    public bool Connected {get;set;}
    public short BinX {get;set;}
    public short BinY {get;set;}
    public int StartX {get;set;}
    public int StartY {get;set;}
    public int NumX {get;set;}
    public int NumY {get;set;}
    public short Gain {get;set;}
    public short Offset {get;set;}
    public bool CoolerOn {get;set;}
    public double SetCCDTemperature {get;set;}
    public int CameraXSize {get{return 128;}}
    public int CameraYSize {get{return 72;}}
    public short GainMin {get{return 0;}}
    public short GainMax {get{return 500;}}
    public short OffsetMin {get{return 0;}}
    public short OffsetMax {get{return 100;}}
    public short MaxBinX {get{return 2;}}
    public short MaxBinY {get{return 2;}}
    public bool CanSetCCDTemperature {get{return true;}}
    public double CCDTemperature {get{return CoolerOn ? SetCCDTemperature : 20;}}
    public bool CanGetCoolerPower {get{return false;}}
    public bool CanAbortExposure {get{return true;}}
    public short SensorType {get{return 0;}}
    public double LastExposureDuration {get{return Seconds;}}
    public string Name {get{return "STA simulator " + (IntPtr.Size*8);}}
    public int CameraState {get{return Exposing && !ImageReady ? 2 : 0;}}
    public bool ImageReady {get{return Exposing && DateTime.UtcNow>=End;}}
    public int[,] ImageArray {
        get {
            CheckSTA();
            if (!ImageReady) throw new InvalidOperationException("No frame");
            int[,] pixels=new int[NumX,NumY];
            for(int y=0;y<NumY;y++)for(int x=0;x<NumX;x++)
                pixels[x,y]=(x==NumX-1 && y==NumY-1) ? 65535 : y*NumX+x;
            if (Id=="Fixture.Bad") pixels[NumX-1,NumY-1]=-1;
            return pixels;
        }
    }
    private Fixture(string id){
        Id=id;
        BinX=1;BinY=1;NumX=CameraXSize;NumY=CameraYSize;
    }
    static void CheckSTA(){
        if(Thread.CurrentThread.GetApartmentState()!=ApartmentState.STA || !Application.MessageLoop ||
            Thread.CurrentThread.ManagedThreadId!=ThreadId)
            throw new Exception("Missing message pump or apartment");
    }
    public static Fixture Open(string kind,string id){
        if (kind!="Camera" || !id.StartsWith("Fixture.")) throw new ArgumentException("Unknown simulator");
        ThreadId=Thread.CurrentThread.ManagedThreadId;
        CheckSTA();
        return new Fixture(id);
    }
    public void StartExposure(double seconds,bool light){
        CheckSTA();
        if(seconds>=10) System.IO.File.WriteAllText("start",Name);
        if(Id=="Fixture.Hung" && seconds>=10) Thread.Sleep(Timeout.Infinite);
        if(Id=="Fixture.Dies" && seconds>=10) Environment.Exit(42);
        Exposing=true;
        Seconds=seconds;
        End=DateTime.UtcNow.AddSeconds(seconds);
    }
    public void AbortExposure(){CheckSTA();Exposing=false;}
    public void SetupDialog(){CheckSTA();}
}
